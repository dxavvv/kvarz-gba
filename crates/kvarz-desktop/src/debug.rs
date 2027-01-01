//! Diagnostic windows: CPU registers, selected I/O registers, palette and VRAM tiles.

use std::sync::Arc;

use eframe::egui::{self, Color32, ColorImage, RichText, TextureHandle, TextureOptions, Vec2};

use crate::emu::{DebugData, Shared};
use crate::i18n::{t, tf};
use crate::theme::{ACCENT, MUTED};

/// State of the tile viewer's controls.
#[derive(Default)]
pub struct View {
    /// Which character block (16 KiB) of VRAM: 0–3 are backgrounds, 4–5 sprites (OBJ).
    block: usize,
    bpp8: bool,
    bank: usize,
    tiles_tex: Option<TextureHandle>,
}

/// 15-bit BGR555 colour → 8 bits per channel (repeating the top bits so that white is white).
pub fn bgr555(c: u16) -> Color32 {
    let ch = |v: u16| ((v & 31) << 3 | (v & 31) >> 2) as u8;
    Color32::from_rgb(ch(c), ch(c >> 5), ch(c >> 10))
}

fn pal_entry(pal: &[u8], index: usize) -> u16 {
    let i = index * 2;
    if i + 1 < pal.len() {
        u16::from_le_bytes([pal[i], pal[i + 1]])
    } else {
        0
    }
}

/// Draws a 16 KiB character block as a picture 256 px wide (32 tiles per row).
/// `bpp8`: 8-bit tiles (full palette), otherwise 4-bit ones with bank `bank` (0–15).
/// `obj_palette`: the sprite palette (from index 256) instead of the background one. Colour 0 is transparent:
/// we draw it as a dark checkerboard so that the tile borders are visible.
pub fn render_tiles(
    vram: &[u8],
    pal: &[u8],
    block: usize,
    bpp8: bool,
    bank: usize,
    obj_palette: bool,
) -> ColorImage {
    let base = block * 0x4000;
    let tile_bytes = if bpp8 { 64 } else { 32 };
    let count: usize = 0x4000 / tile_bytes;
    let tiles_per_row = 32;
    let rows = count.div_ceil(tiles_per_row);
    let (w, h) = (tiles_per_row * 8, rows * 8);
    let mut pixels = vec![Color32::BLACK; w * h];
    let pal_base = if obj_palette { 256 } else { 0 };
    for t in 0..count {
        let (tx, ty) = (t % tiles_per_row, t / tiles_per_row);
        for y in 0..8 {
            for x in 0..8 {
                let color_index = if bpp8 {
                    vram.get(base + t * 64 + y * 8 + x).copied().unwrap_or(0) as usize
                } else {
                    let b = vram
                        .get(base + t * 32 + y * 4 + x / 2)
                        .copied()
                        .unwrap_or(0);
                    let nib = if x & 1 == 0 { b & 15 } else { b >> 4 } as usize;
                    if nib == 0 { 0 } else { bank * 16 + nib }
                };
                let color = if color_index == 0 {
                    if (tx + ty) % 2 == 0 {
                        Color32::from_rgb(0x16, 0x19, 0x22)
                    } else {
                        Color32::from_rgb(0x1C, 0x20, 0x2A)
                    }
                } else {
                    bgr555(pal_entry(pal, pal_base + color_index))
                };
                pixels[(ty * 8 + y) * w + tx * 8 + x] = color;
            }
        }
    }
    ColorImage::new([w, h], pixels)
}

/// Names of the processor's operating modes (bits 0–4 of CPSR).
fn mode_name(cpsr: u32) -> &'static str {
    match cpsr & 0x1F {
        0x10 => "User",
        0x11 => "FIQ",
        0x12 => "IRQ",
        0x13 => "Supervisor",
        0x17 => "Abort",
        0x1B => "Undefined",
        0x1F => "System",
        _ => "?",
    }
}

fn io16(io: &[u8], offset: usize) -> u16 {
    if offset + 1 < io.len() {
        u16::from_le_bytes([io[offset], io[offset + 1]])
    } else {
        0
    }
}

pub fn show(ctx: &egui::Context, shared: &Arc<Shared>, view: &mut View, open: [&mut bool; 3]) {
    let [cpu, palette, tiles] = open;
    let data: DebugData = shared.debug.lock().map(|d| d.clone()).unwrap_or_default();
    egui::Window::new(t("CPU and I/O registers"))
        .id(egui::Id::NULL.with("win_cpu"))
        .open(cpu)
        .default_width(420.0)
        .default_pos([60.0, 80.0])
        .show(ctx, |ui| cpu_ui(ui, &data));
    egui::Window::new(t("Colour palette"))
        .id(egui::Id::NULL.with("win_palette"))
        .open(palette)
        .default_pos([460.0, 100.0])
        .resizable(false)
        .show(ctx, |ui| palette_ui(ui, &data));
    egui::Window::new(t("VRAM tiles"))
        .id(egui::Id::NULL.with("win_tiles"))
        .open(tiles)
        .default_pos([520.0, 140.0])
        .resizable(false)
        .show(ctx, |ui| tiles_ui(ui, ctx, &data, view));
}

fn cpu_ui(ui: &mut egui::Ui, d: &DebugData) {
    egui::Grid::new("regs")
        .num_columns(4)
        .spacing([18.0, 4.0])
        .show(ui, |ui| {
            for row in 0..8 {
                for col in 0..2 {
                    let i = row + col * 8;
                    let name = match i {
                        13 => "SP".to_owned(),
                        14 => "LR".to_owned(),
                        15 => "PC".to_owned(),
                        _ => format!("R{i}"),
                    };
                    ui.label(RichText::new(name).monospace().color(ACCENT));
                    ui.label(RichText::new(format!("{:08X}", d.regs[i])).monospace());
                }
                ui.end_row();
            }
        });
    ui.separator();
    let flag = |bit: u32, name: &str| {
        if d.cpsr >> bit & 1 != 0 {
            name.to_owned()
        } else {
            "·".to_owned()
        }
    };
    ui.label(
        RichText::new(format!(
            "CPSR {:08X}   {}{}{}{}  {}{}{}   {}",
            d.cpsr,
            flag(31, "N"),
            flag(30, "Z"),
            flag(29, "C"),
            flag(28, "V"),
            flag(7, "I"),
            flag(6, "F"),
            flag(5, "T"),
            tf("mode: {0}", &[&mode_name(d.cpsr)])
        ))
        .monospace(),
    );
    ui.separator();
    ui.label(
        RichText::new(t("SELECTED I/O REGISTERS"))
            .small()
            .color(MUTED),
    );
    let dispcnt = io16(&d.io, 0);
    let bgs: String = (0..4)
        .filter(|b| dispcnt >> (8 + b) & 1 != 0)
        .map(|b| format!("BG{b} "))
        .collect();
    let line = |ui: &mut egui::Ui, k: &str, v: String| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{k:<9}")).monospace().color(ACCENT));
            ui.label(RichText::new(v).monospace());
        });
    };
    line(
        ui,
        "DISPCNT",
        format!(
            "{dispcnt:04X}  {}  {bgs}{}",
            tf("mode {0}", &[&(dispcnt & 7)]),
            if dispcnt & 0x1000 != 0 { "OBJ" } else { "" }
        ),
    );
    line(ui, "DISPSTAT", format!("{:04X}", io16(&d.io, 4)));
    line(ui, "VCOUNT", format!("{}", io16(&d.io, 6)));
    line(
        ui,
        "IE / IF",
        format!("{:04X} / {:04X}", io16(&d.io, 0x200), io16(&d.io, 0x202)),
    );
    line(ui, "IME", format!("{}", io16(&d.io, 0x208) & 1));
    line(ui, "WAITCNT", format!("{:04X}", io16(&d.io, 0x204)));
}

fn palette_ui(ui: &mut egui::Ui, d: &DebugData) {
    for (title, base) in [(t("BACKGROUND (BG)"), 0usize), (t("SPRITES (OBJ)"), 256)] {
        ui.label(RichText::new(title).small().color(MUTED));
        let cell = 16.0;
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(cell * 16.0), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        for i in 0..256 {
            let c = pal_entry(&d.palette, base + i);
            let min = rect.min + egui::vec2((i % 16) as f32 * cell, (i / 16) as f32 * cell);
            painter.rect_filled(
                egui::Rect::from_min_size(min, Vec2::splat(cell)).shrink(0.5),
                2.0,
                bgr555(c),
            );
        }
        if let Some(p) = resp.hover_pos() {
            let (cx, cy) = (
                ((p.x - rect.min.x) / cell) as usize,
                ((p.y - rect.min.y) / cell) as usize,
            );
            if cx < 16 && cy < 16 {
                let idx = cy * 16 + cx;
                let c = pal_entry(&d.palette, base + idx);
                resp.on_hover_text(tf(
                    "index {0} (bank {1}, colour {2})\nBGR555 {3}  R{4} G{5} B{6}",
                    &[
                        &idx,
                        &(idx / 16),
                        &(idx % 16),
                        &format!("{c:04X}"),
                        &(c & 31),
                        &((c >> 5) & 31),
                        &((c >> 10) & 31),
                    ],
                ));
            }
        }
        ui.add_space(6.0);
    }
}

fn tiles_ui(ui: &mut egui::Ui, ctx: &egui::Context, d: &DebugData, view: &mut View) {
    ui.horizontal(|ui| {
        ui.label(t("Block"));
        for b in 0..6 {
            let label = if b < 4 {
                format!("BG {b}")
            } else {
                format!("OBJ {}", b - 4)
            };
            ui.selectable_value(&mut view.block, b, label);
        }
    });
    ui.horizontal(|ui| {
        ui.selectable_value(&mut view.bpp8, false, "4 bpp");
        ui.selectable_value(&mut view.bpp8, true, "8 bpp");
        if !view.bpp8 {
            ui.add(egui::Slider::new(&mut view.bank, 0..=15).text(t("palette bank")));
        }
    });
    if d.vram.is_empty() {
        ui.label(RichText::new(t("Waiting for data from the emulator…")).color(MUTED));
        return;
    }
    let image = render_tiles(
        &d.vram,
        &d.palette,
        view.block,
        view.bpp8,
        view.bank,
        view.block >= 4,
    );
    let size = Vec2::new(
        image.resolution()[0] as f32 * 2.0,
        image.resolution()[1] as f32 * 2.0,
    );
    match &mut view.tiles_tex {
        Some(t) => t.set(image, TextureOptions::NEAREST),
        None => view.tiles_tex = Some(ctx.load_texture("tiles", image, TextureOptions::NEAREST)),
    }
    if let Some(t) = &view.tiles_tex {
        ui.image((t.id(), size));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgr555_expands_to_full_range() {
        assert_eq!(bgr555(0x7FFF), Color32::from_rgb(255, 255, 255));
        assert_eq!(bgr555(0), Color32::from_rgb(0, 0, 0));
        assert_eq!(bgr555(0x001F), Color32::from_rgb(255, 0, 0));
        assert_eq!(bgr555(0x7C00), Color32::from_rgb(0, 0, 255));
    }

    #[test]
    fn four_bit_tiles_use_palette_bank_and_low_nibble_first() {
        let mut vram = vec![0u8; 0x18000];
        vram[0] = 0x21; // pixel 0 = colour 1, pixel 1 = colour 2
        let mut pal = vec![0u8; 1024];
        // bank 3: colours 49 and 50
        pal[49 * 2..49 * 2 + 2].copy_from_slice(&0x001Fu16.to_le_bytes());
        pal[50 * 2..50 * 2 + 2].copy_from_slice(&0x03E0u16.to_le_bytes());
        let img = render_tiles(&vram, &pal, 0, false, 3, false);
        assert_eq!(img.resolution(), [256, 128]);
        assert_eq!(img.pixels()[0], Color32::from_rgb(255, 0, 0));
        assert_eq!(img.pixels()[1], Color32::from_rgb(0, 255, 0));
    }

    #[test]
    fn eight_bit_tiles_read_full_palette_and_obj_uses_upper_half() {
        let mut vram = vec![0u8; 0x18000];
        vram[0x10000] = 5; // OBJ block 0, first pixel
        let mut pal = vec![0u8; 1024];
        pal[(256 + 5) * 2..(256 + 5) * 2 + 2].copy_from_slice(&0x7C00u16.to_le_bytes());
        let img = render_tiles(&vram, &pal, 4, true, 0, true);
        assert_eq!(img.resolution(), [256, 64]);
        assert_eq!(img.pixels()[0], Color32::from_rgb(0, 0, 255));
    }

    #[test]
    fn io_and_mode_helpers() {
        assert_eq!(io16(&[0x34, 0x12], 0), 0x1234);
        assert_eq!(io16(&[0x34], 0), 0);
        assert_eq!(mode_name(0x13), "Supervisor");
        assert_eq!(mode_name(0x1F), "System");
    }
}
