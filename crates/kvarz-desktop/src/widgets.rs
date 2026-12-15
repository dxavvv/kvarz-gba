//! Własne, rysowane elementy interfejsu: ikony wektorowe, logo, kafelki i odznaki gier.
//!
//! Domyślna czcionka egui nie zawiera symboli (▶, ⏸, ⟲…), więc ikony składamy z kształtów –
//! dzięki temu wyglądają tak samo na każdym systemie i skalują się bez rozmycia.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Response, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2, epaint, pos2, vec2,
};

use crate::theme::{ACCENT, ACCENT_DIM, CARD, CARD_HOVER, LINE, MUTED, R_MD, R_SM, RAISED, TEXT};

/// Ikony dostępne w kafelkach i pasku narzędzi.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Play,
    Pause,
    Reset,
    Fast,
    Camera,
    Speaker,
    Mute,
    Record,
    Stop,
    Fullscreen,
    Restore,
    Panel,
    Mic,
    MicOff,
}

/// Rysuje ikonę o środku `c` i „wysokości” `s` (pełny rozmiar pola, nie promień).
pub fn paint_icon(p: &Painter, c: Pos2, s: f32, icon: Icon, col: Color32) {
    let stroke = Stroke::new((s * 0.10).max(1.5), col);
    match icon {
        Icon::Play => {
            p.add(Shape::convex_polygon(
                vec![
                    c + vec2(-0.26 * s, -0.40 * s),
                    c + vec2(0.40 * s, 0.0),
                    c + vec2(-0.26 * s, 0.40 * s),
                ],
                col,
                Stroke::NONE,
            ));
        }
        Icon::Pause => {
            for dx in [-0.2, 0.2] {
                p.rect_filled(
                    Rect::from_center_size(c + vec2(dx * s, 0.0), vec2(0.22 * s, 0.76 * s)),
                    2.0,
                    col,
                );
            }
        }
        Icon::Reset => {
            let r = 0.34 * s;
            let (a0, sweep) = (-0.55_f32, 4.9_f32);
            let pts = arc_points(c, r, a0, a0 + sweep, 28);
            p.add(Shape::line(pts.clone(), stroke));
            // Grot strzałki na końcu łuku, zwrócony wzdłuż stycznej.
            let a = a0 + sweep;
            let end = *pts.last().unwrap_or(&c);
            let tangent = vec2(-a.sin(), a.cos());
            let radial = vec2(a.cos(), a.sin());
            let head = [
                end + radial * 0.17 * s,
                end - radial * 0.17 * s,
                end + tangent * 0.28 * s,
            ];
            p.add(Shape::convex_polygon(head.to_vec(), col, Stroke::NONE));
        }
        Icon::Fast => {
            for dx in [-0.22, 0.2] {
                let x = dx * s;
                p.add(Shape::convex_polygon(
                    vec![
                        c + vec2(x - 0.2 * s, -0.34 * s),
                        c + vec2(x + 0.22 * s, 0.0),
                        c + vec2(x - 0.2 * s, 0.34 * s),
                    ],
                    col,
                    Stroke::NONE,
                ));
            }
        }
        Icon::Camera => {
            let body = Rect::from_center_size(c + vec2(0.0, 0.06 * s), vec2(0.86 * s, 0.56 * s));
            p.rect_stroke(body, 0.1 * s, stroke, StrokeKind::Inside);
            p.rect_filled(
                Rect::from_center_size(c + vec2(-0.2 * s, -0.27 * s), vec2(0.26 * s, 0.1 * s)),
                1.5,
                col,
            );
            p.circle_stroke(body.center(), 0.14 * s, stroke);
        }
        Icon::Record => {
            p.circle_filled(c, 0.30 * s, col);
        }
        Icon::Stop => {
            p.rect_filled(
                Rect::from_center_size(c, Vec2::splat(0.52 * s)),
                0.08 * s,
                col,
            );
        }
        Icon::Fullscreen | Icon::Restore => {
            // Cztery „narożniki”: na zewnątrz (pełny ekran) albo do środka (wyjście z pełnego ekranu).
            let (at, arm) = if icon == Icon::Fullscreen {
                (0.38 * s, 0.2 * s)
            } else {
                (0.14 * s, 0.2 * s)
            };
            for (sx, sy) in [(-1.0_f32, -1.0_f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let corner = c + vec2(sx * at, sy * at);
                let dir = if icon == Icon::Fullscreen { -1.0 } else { 1.0 };
                p.line_segment([corner, corner + vec2(sx * dir * arm, 0.0)], stroke);
                p.line_segment([corner, corner + vec2(0.0, sy * dir * arm)], stroke);
            }
        }
        Icon::Mic | Icon::MicOff => {
            // Kapsuła, uchwyt w kształcie litery U, nóżka i podstawa; „wyłączony” ma ukośną kreskę.
            let center = c + vec2(0.0, -0.04 * s);
            let r = 0.27 * s;
            p.rect_filled(
                Rect::from_center_size(c + vec2(0.0, -0.16 * s), vec2(0.28 * s, 0.46 * s)),
                0.14 * s,
                col,
            );
            p.add(Shape::line(
                arc_points(center, r, 0.0, std::f32::consts::PI, 14),
                stroke,
            ));
            p.line_segment(
                [center + vec2(0.0, r), center + vec2(0.0, r + 0.12 * s)],
                stroke,
            );
            p.line_segment(
                [
                    center + vec2(-0.12 * s, r + 0.12 * s),
                    center + vec2(0.12 * s, r + 0.12 * s),
                ],
                stroke,
            );
            if icon == Icon::MicOff {
                p.line_segment(
                    [c + vec2(-0.4 * s, -0.4 * s), c + vec2(0.4 * s, 0.4 * s)],
                    Stroke::new(stroke.width * 1.3, col),
                );
            }
        }
        Icon::Panel => {
            let body = Rect::from_center_size(c, vec2(0.84 * s, 0.64 * s));
            p.rect_stroke(body, 0.1 * s, stroke, StrokeKind::Inside);
            let x = body.right() - 0.26 * s;
            p.line_segment([pos2(x, body.top()), pos2(x, body.bottom())], stroke);
        }
        Icon::Speaker | Icon::Mute => {
            let x = c.x - 0.1 * s;
            p.rect_filled(
                Rect::from_min_max(
                    pos2(x - 0.28 * s, c.y - 0.13 * s),
                    pos2(x - 0.1 * s, c.y + 0.13 * s),
                ),
                1.5,
                col,
            );
            p.add(Shape::convex_polygon(
                vec![
                    pos2(x - 0.1 * s, c.y - 0.13 * s),
                    pos2(x + 0.14 * s, c.y - 0.34 * s),
                    pos2(x + 0.14 * s, c.y + 0.34 * s),
                    pos2(x - 0.1 * s, c.y + 0.13 * s),
                ],
                col,
                Stroke::NONE,
            ));
            if icon == Icon::Speaker {
                for r in [0.22, 0.38] {
                    p.add(Shape::line(
                        arc_points(pos2(x + 0.14 * s, c.y), r * s, -0.75, 0.75, 10),
                        stroke,
                    ));
                }
            } else {
                let o = pos2(x + 0.32 * s, c.y);
                p.line_segment(
                    [o + vec2(0.0, -0.14 * s), o + vec2(0.26 * s, 0.14 * s)],
                    stroke,
                );
                p.line_segment(
                    [o + vec2(0.0, 0.14 * s), o + vec2(0.26 * s, -0.14 * s)],
                    stroke,
                );
            }
        }
    }
}

/// Punkty łuku okręgu (kąty w radianach, ekran ma oś Y w dół, więc rosnący kąt = zgodnie z zegarem).
pub fn arc_points(center: Pos2, radius: f32, from: f32, to: f32, segments: usize) -> Vec<Pos2> {
    (0..=segments)
        .map(|i| {
            let a = from + (to - from) * i as f32 / segments as f32;
            center + vec2(a.cos(), a.sin()) * radius
        })
        .collect()
}

/// Kafelek z ikoną i podpisem. `active` podświetla go akcentem (np. włączone turbo).
pub fn tile_button(
    ui: &mut Ui,
    size: Vec2,
    icon: Icon,
    label: &str,
    active: bool,
    enabled: bool,
) -> Response {
    tile_button_with(ui, size, icon, label, active, enabled, ACCENT)
}

/// Jak [`tile_button`], ale z własnym kolorem „aktywnego” stanu (np. czerwony dla nagrywania).
pub fn tile_button_with(
    ui: &mut Ui,
    size: Vec2,
    icon: Icon,
    label: &str,
    active: bool,
    enabled: bool,
    accent: Color32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hot = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let (bg, border, fg) = if active {
        (
            mix(
                Color32::from_rgb(0x1C, 0x20, 0x2A),
                accent,
                if pressed { 0.28 } else { 0.35 },
            ),
            Stroke::new(1.0, accent),
            accent,
        )
    } else if hot {
        (
            if pressed {
                Color32::from_rgb(0x1B, 0x1F, 0x29)
            } else {
                CARD_HOVER
            },
            Stroke::new(1.0, ACCENT_DIM),
            TEXT,
        )
    } else {
        (RAISED, Stroke::new(1.0, LINE), TEXT)
    };
    let fg = if icon == Icon::Record && !active {
        accent
    } else {
        fg
    };
    let fg = if enabled {
        fg
    } else {
        MUTED.gamma_multiply(0.55)
    };
    let p = ui.painter();
    p.rect_filled(rect, R_MD, bg);
    p.rect_stroke(rect, R_MD, border, StrokeKind::Inside);
    paint_icon(
        p,
        rect.center_top() + vec2(0.0, size.y * 0.36),
        size.y * 0.36,
        icon,
        fg,
    );
    p.text(
        rect.center_bottom() - vec2(0.0, 7.0),
        Align2::CENTER_BOTTOM,
        label,
        FontId::proportional(11.5),
        if active { accent } else { MUTED },
    );
    resp
}

/// Przycisk-ikona bez ramki (okrągłe podświetlenie po najechaniu). `tint` zastępuje kolor aktywnego stanu.
pub fn icon_button(
    ui: &mut Ui,
    size: f32,
    icon: Icon,
    active: bool,
    tint: Option<Color32>,
    tip: impl AsRef<str>,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let hot = resp.hovered();
    let accent = tint.unwrap_or(ACCENT);
    let p = ui.painter();
    if active || hot {
        let bg = if active {
            mix(Color32::from_rgb(0x1C, 0x20, 0x2A), accent, 0.30)
        } else {
            CARD_HOVER
        };
        p.rect_filled(rect, R_MD, bg);
    }
    // Ikona nagrywania jest czerwona także w spoczynku – ma być widoczna jako „REC”.
    let fg = if active || (icon == Icon::Record && tint.is_some()) {
        accent
    } else if hot {
        Color32::WHITE
    } else {
        TEXT
    };
    paint_icon(p, rect.center(), size * 0.62, icon, fg);
    resp.on_hover_text(tip.as_ref())
}

/// Karta: wypełniona powierzchnia z zaokrągleniem i marginesem; zajmuje całą dostępną szerokość.
pub fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(CARD)
        .corner_radius(R_MD)
        .inner_margin(14.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

/// Podpis sekcji: małe litery kapitalikami w kolorze wyciszonym (jeden styl w całym programie).
pub fn caption(ui: &mut Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .small()
            .color(MUTED)
            .extra_letter_spacing(1.2),
    );
}

/// Wiersz z przełącznikiem: opis po lewej, „suwak” po prawej. Zwraca `true`, gdy wartość się zmieniła.
pub fn toggle_row(ui: &mut Ui, label: &str, hint: Option<&str>, value: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(label);
            if let Some(h) = hint {
                ui.label(egui::RichText::new(h).small().color(MUTED));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (rect, resp) = ui.allocate_exact_size(vec2(38.0, 22.0), Sense::click());
            if resp.clicked() {
                *value = !*value;
                changed = true;
            }
            let t = ui.ctx().animate_bool_with_time(resp.id, *value, 0.12);
            let track = mix(Color32::from_rgb(0x34, 0x3B, 0x4D), ACCENT, t);
            let p = ui.painter();
            p.rect_filled(rect, rect.height() / 2.0, track);
            let knob_x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
            p.circle_filled(
                pos2(knob_x, rect.center().y),
                8.0,
                if *value {
                    Color32::from_rgb(0x08, 0x1A, 0x1A)
                } else {
                    Color32::from_rgb(0xE6, 0xE9, 0xF0)
                },
            );
            if resp.hovered() {
                p.rect_stroke(
                    rect,
                    rect.height() / 2.0,
                    Stroke::new(1.0, ACCENT_DIM),
                    StrokeKind::Outside,
                );
            }
        });
    });
    changed
}

/// Kontrolka segmentowa: jedna z kilku opcji obok siebie. Zwraca `true`, gdy wybór się zmienił.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let mut changed = false;
    egui::Frame::new()
        .fill(CARD)
        .corner_radius(R_MD)
        .inner_margin(3.0)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            // Układ wymuszamy od lewej – rodzic bywa „od prawej” i odwróciłby kolejność opcji.
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                for (v, label) in options {
                    let selected = *value == *v;
                    let font = FontId::proportional(13.5);
                    let galley = ui.painter().layout_no_wrap((*label).to_owned(), font, TEXT);
                    let (rect, resp) =
                        ui.allocate_exact_size(vec2(galley.size().x + 22.0, 26.0), Sense::click());
                    let bg = if selected {
                        ACCENT_DIM
                    } else if resp.hovered() {
                        CARD_HOVER
                    } else {
                        Color32::TRANSPARENT
                    };
                    ui.painter().rect_filled(rect, R_MD - 3.0, bg);
                    let color = if selected { ACCENT } else { TEXT };
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(13.5),
                        color,
                    );
                    if resp.clicked() && !selected {
                        *value = *v;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// Główny przycisk akcji (wypełniony akcentem). Zwraca odpowiedź do sprawdzenia `.clicked()`.
pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(
        egui::Button::new(
            egui::RichText::new(text)
                .strong()
                .color(Color32::from_rgb(0x08, 0x1A, 0x1A)),
        )
        .fill(ACCENT)
        .corner_radius(R_MD),
    )
}

/// „Kapsel” klawisza (np. `Ctrl+O`) – ten sam wygląd na ekranie startowym i w pomocy.
pub fn keycap(ui: &mut Ui, text: &str) {
    egui::Frame::new()
        .fill(RAISED)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(R_SM)
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).small().monospace().color(ACCENT));
        });
}

/// Klikalny „kapsel” klawisza (do przypisywania skrótów); `waiting` = czeka na naciśnięcie klawisza.
pub fn key_button(ui: &mut Ui, text: &str, waiting: bool) -> egui::Response {
    let color = if waiting { crate::theme::REC } else { ACCENT };
    let button = egui::Button::new(egui::RichText::new(text).monospace().color(color))
        .min_size(vec2(104.0, 24.0))
        .fill(if waiting {
            crate::theme::CARD_HOVER
        } else {
            RAISED
        })
        .stroke(Stroke::new(1.0, if waiting { color } else { LINE }))
        .corner_radius(R_SM);
    ui.add(button)
}

/// Wskaźnik poziomu sygnału (0–1): poziomy pasek, zielony → czerwony przy przesterowaniu.
pub fn level_meter(ui: &mut Ui, width: f32, level: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, Color32::from_rgb(0x10, 0x13, 0x1A));
    let l = level.clamp(0.0, 1.0);
    let color = if l > 0.9 {
        crate::theme::ERROR
    } else if l > 0.7 {
        crate::theme::WARN
    } else {
        Color32::from_rgb(0x5C, 0xE0, 0x8A)
    };
    p.rect_filled(
        Rect::from_min_size(rect.min, vec2(rect.width() * l, rect.height())),
        3.0,
        color,
    );
}

/// Kolor sygnalizujący nagrywanie.
pub const REC_RED: Color32 = crate::theme::REC;

/// Czas `mm:ss` (lub `h:mm:ss`) z liczby klatek przy 59,7275 Hz.
pub fn format_clock(frames: u64) -> String {
    let secs = (frames as f64 / 59.7275) as u64;
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}

/// Mieszanie dwóch kolorów (`t` = 0 → `a`, `t` = 1 → `b`).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// Prostokąt z pionowym gradientem (siatka trójkątów, bez zaokrągleń).
pub fn gradient_rect(p: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = epaint::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    p.add(Shape::mesh(mesh));
}

/// Logo: sześciokątny kryształ kwarcu o sześciu ściankach (od jasnej po ciemną).
pub fn paint_logo(p: &Painter, c: Pos2, r: f32) {
    const FACETS: [Color32; 6] = [
        Color32::from_rgb(0x9B, 0xF5, 0xEE),
        Color32::from_rgb(0x3F, 0xD0, 0xC9),
        Color32::from_rgb(0x23, 0x93, 0x9A),
        Color32::from_rgb(0x2C, 0x5F, 0xB0),
        Color32::from_rgb(0x4A, 0x86, 0xE0),
        Color32::from_rgb(0x6C, 0xE6, 0xDD),
    ];
    let vertex = |k: usize| {
        let a = -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::FRAC_PI_3;
        c + vec2(a.cos(), a.sin()) * r
    };
    for (k, col) in FACETS.iter().enumerate() {
        p.add(Shape::convex_polygon(
            vec![c, vertex(k), vertex(k + 1)],
            *col,
            Stroke::new(0.6, Color32::from_white_alpha(30)),
        ));
    }
    let outline: Vec<Pos2> = (0..=6).map(vertex).collect();
    p.add(Shape::line(
        outline,
        Stroke::new((r * 0.045).max(1.0), Color32::from_white_alpha(120)),
    ));
    // Odblask na górnej krawędzi.
    p.add(Shape::line(
        vec![
            vertex(0) + vec2(r * 0.12, r * 0.18),
            vertex(1) + vec2(-r * 0.2, r * 0.06),
        ],
        Stroke::new((r * 0.05).max(1.0), Color32::from_white_alpha(190)),
    ));
}

/// Miękka poświata (koncentryczne półprzezroczyste koła).
pub fn paint_glow(p: &Painter, c: Pos2, radius: f32, color: Color32, strength: u8) {
    const RINGS: u32 = 14;
    for i in (1..=RINGS).rev() {
        let t = i as f32 / RINGS as f32;
        let alpha = (strength as f32 * (1.0 - t) * (1.0 - t) / 3.0) as u8;
        p.circle_filled(
            c,
            radius * t,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha.max(1)),
        );
    }
}

/// Inicjały tytułu do odznaki: pierwsze litery dwóch pierwszych słów (lub dwie litery jednego).
pub fn initials(title: &str) -> String {
    let words: Vec<&str> = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let up = |s: &str, n: usize| {
        s.chars()
            .take(n)
            .flat_map(char::to_uppercase)
            .collect::<String>()
    };
    match words.as_slice() {
        [] => "?".to_owned(),
        [one] => up(one, 2),
        [a, b, ..] => format!("{}{}", up(a, 1), up(b, 1)),
    }
}

/// Dwa kolory odznaki wyznaczone deterministycznie z ciągu (kodu gry), żeby ta sama gra zawsze wyglądała tak samo.
pub fn badge_colors(seed: &str) -> (Color32, Color32) {
    let mut h: u32 = 0x811C_9DC5;
    for b in seed.bytes() {
        h = (h ^ b as u32).wrapping_mul(0x0100_0193);
    }
    let hue = (h % 360) as f32 / 360.0;
    let a: Color32 = egui::ecolor::Hsva::new(hue, 0.62, 0.92, 1.0).into();
    let b: Color32 = egui::ecolor::Hsva::new((hue + 0.08).fract(), 0.78, 0.55, 1.0).into();
    (a, b)
}

/// Kwadratowa odznaka z inicjałami (okładka zastępcza).
pub fn paint_badge(p: &Painter, rect: Rect, seed: &str, text: &str) {
    let (a, b) = badge_colors(seed);
    let r = (rect.height() * 0.22).round();
    p.rect_filled(rect, r, a);
    let lower = Rect::from_min_max(pos2(rect.left(), rect.center().y), rect.max);
    let cr = CornerRadius {
        nw: 0,
        ne: 0,
        sw: r as u8,
        se: r as u8,
    };
    p.rect_filled(lower, cr, b);
    p.rect_stroke(
        rect,
        r,
        Stroke::new(1.0, Color32::from_white_alpha(40)),
        StrokeKind::Inside,
    );
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(rect.height() * 0.4),
        Color32::from_white_alpha(245),
    );
}

/// Mały wykres przebiegu FPS (ostatnie próbki) w prostokącie `rect`; 100% = pełna wysokość.
pub fn paint_sparkline(p: &Painter, rect: Rect, samples: &[f32], color: Color32) {
    p.rect_filled(rect, 4.0, Color32::from_rgb(0x10, 0x13, 0x1A));
    if samples.len() < 2 {
        return;
    }
    let top = samples.iter().copied().fold(60.0_f32, f32::max).max(1.0) * 1.25;
    let n = samples.len();
    let pts: Vec<Pos2> = samples
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = rect.left() + 2.0 + (rect.width() - 4.0) * i as f32 / (n - 1) as f32;
            let y = rect.bottom() - 2.0 - (rect.height() - 4.0) * (v / top).clamp(0.0, 1.0);
            pos2(x, y)
        })
        .collect();
    p.add(Shape::line(pts, Stroke::new(1.4, color)));
}

/// Wartość suwaka dla pozycji `x` na torze o lewej krawędzi `left` i szerokości `width`
/// (zaokrąglona do 5%, ograniczona do `0..=max`).
pub fn volume_from_x(x: f32, left: f32, width: f32, max: f32) -> f32 {
    let t = ((x - left) / width.max(1.0)).clamp(0.0, 1.0);
    ((t * max / 0.05).round() * 0.05).clamp(0.0, max)
}

/// Własny suwak głośności z widocznym torem i gałką. Zwraca `true`, gdy wartość się zmieniła.
pub fn volume_bar(ui: &mut Ui, width: f32, value: &mut f32, max: f32, muted: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 22.0), Sense::click_and_drag());
    let mut changed = false;
    if (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let v = volume_from_x(pos.x, rect.left() + 8.0, rect.width() - 16.0, max);
        if (v - *value).abs() > f32::EPSILON {
            *value = v;
            changed = true;
        }
    }
    let p = ui.painter();
    let track = Rect::from_center_size(rect.center(), vec2(rect.width() - 16.0, 6.0));
    p.rect_filled(track, 3.0, Color32::from_rgb(0x10, 0x13, 0x1A));
    p.rect_stroke(track, 3.0, Stroke::new(1.0, LINE), StrokeKind::Outside);
    let frac = (*value / max).clamp(0.0, 1.0);
    let fill = Rect::from_min_size(track.min, vec2(track.width() * frac, track.height()));
    let color = if muted { MUTED } else { ACCENT };
    p.rect_filled(fill, 3.0, color);
    let knob = pos2(track.left() + track.width() * frac, track.center().y);
    p.circle_filled(
        knob,
        if resp.hovered() || resp.dragged() {
            8.0
        } else {
            7.0
        },
        Color32::from_rgb(0xF2, 0xF5, 0xFA),
    );
    p.circle_stroke(knob, 7.0, Stroke::new(1.5, color));
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_take_first_letters_of_words() {
        assert_eq!(initials("Pokemon FireRed"), "PF");
        assert_eq!(initials("zelda"), "ZE");
        assert_eq!(initials("  --  "), "?");
        assert_eq!(initials("super-mario_advance 2"), "SM");
    }

    #[test]
    fn badge_colors_are_stable_and_distinct() {
        assert_eq!(badge_colors("BPRE"), badge_colors("BPRE"));
        assert_ne!(badge_colors("BPRE"), badge_colors("AGBJ"));
    }

    #[test]
    fn mix_interpolates_and_clamps() {
        let (a, b) = (Color32::from_rgb(0, 0, 0), Color32::from_rgb(200, 100, 50));
        assert_eq!(mix(a, b, 0.0), a);
        assert_eq!(mix(a, b, 1.0), b);
        assert_eq!(mix(a, b, 0.5), Color32::from_rgb(100, 50, 25));
        assert_eq!(mix(a, b, 9.0), b);
    }

    #[test]
    fn volume_maps_position_to_stepped_value() {
        assert_eq!(volume_from_x(0.0, 10.0, 100.0, 1.5), 0.0); // lewo od toru
        assert_eq!(volume_from_x(500.0, 10.0, 100.0, 1.5), 1.5); // prawo od toru
        assert!((volume_from_x(60.0, 10.0, 100.0, 1.5) - 0.75).abs() < 1e-5); // środek
        assert!((volume_from_x(46.0, 10.0, 100.0, 1.5) - 0.55).abs() < 1e-5); // krok 5%
    }

    #[test]
    fn level_and_icons_do_not_panic() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            level_meter(ui, 100.0, 2.0);
            paint_icon(
                ui.painter(),
                pos2(10.0, 10.0),
                20.0,
                Icon::Mic,
                Color32::WHITE,
            );
            paint_icon(
                ui.painter(),
                pos2(10.0, 10.0),
                20.0,
                Icon::MicOff,
                Color32::WHITE,
            );
        });
        // egui w trybie debug wymaga zużycia zmian tekstur przed zwolnieniem wyniku.
        output.textures_delta.clear();
    }

    #[test]
    fn clock_formats_minutes_and_hours() {
        assert_eq!(format_clock(0), "00:00");
        assert_eq!(format_clock(60 * 60), "01:00");
        assert_eq!(format_clock(((3725.0_f64) * 59.7275) as u64 + 1), "1:02:05");
    }

    #[test]
    fn arc_has_requested_endpoints() {
        let pts = arc_points(pos2(10.0, 10.0), 5.0, 0.0, std::f32::consts::PI, 8);
        assert_eq!(pts.len(), 9);
        assert!((pts[0] - pos2(15.0, 10.0)).length() < 1e-4);
        assert!((pts[8] - pos2(5.0, 10.0)).length() < 1e-3);
    }

    #[test]
    fn every_icon_paints_something() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            for icon in [
                Icon::Play,
                Icon::Pause,
                Icon::Reset,
                Icon::Fast,
                Icon::Camera,
                Icon::Speaker,
                Icon::Mute,
                Icon::Record,
                Icon::Stop,
                Icon::Fullscreen,
                Icon::Restore,
                Icon::Panel,
            ] {
                paint_icon(ui.painter(), pos2(50.0, 50.0), 24.0, icon, Color32::WHITE);
            }
            paint_logo(ui.painter(), pos2(80.0, 80.0), 30.0);
            paint_sparkline(
                ui.painter(),
                Rect::from_min_size(pos2(0.0, 0.0), vec2(60.0, 16.0)),
                &[10.0, 60.0, 30.0],
                ACCENT,
            );
        });
        output.textures_delta.clear();
    }
}
