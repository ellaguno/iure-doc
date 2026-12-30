//! S1.12: tablas dibujadas en su lugar dentro del editor por bloques.
//!
//! Una tabla de Markdown se ve como cuadrícula: cada celda es un campo con su texto (Markdown en
//! línea). Tab / Mayús+Tab pasan de celda en celda (Tab en la última agrega una fila), Intro baja
//! (y agrega una fila al final), las flechas arriba/abajo cambian de fila y salen de la tabla. Con
//! una celda activa, una barra pequeña agrega o quita filas y columnas, alinea la columna o muestra
//! el Markdown de la tabla. Solo una tabla que se cambia se vuelve a escribir.

use egui::{FontId, Id, Key, Modifiers, Ui};
use iure_doc::Align;
use iure_doc::table::Grid;
use iurefficient_ui::lang::pick;

use crate::EditorStyle;

/// Qué pidió la tabla este cuadro.
pub(crate) enum TableAct {
    /// La tabla cambió: su Markdown nuevo.
    Changed(String),
    /// Salir de la tabla hacia arriba (`false`) o hacia abajo (`true`).
    Leave(bool),
    /// Ver y editar el Markdown de la tabla.
    Raw,
}

pub(crate) struct TableOut {
    pub act: Option<TableAct>,
    /// La celda con el foco (fila, columna).
    pub focused: Option<(usize, usize)>,
    /// Celda que debe tomar el foco el cuadro siguiente.
    pub focus_next: Option<(usize, usize)>,
    pub rect: egui::Rect,
}

pub(crate) fn cell_id(base: Id, r: usize, c: usize) -> Id {
    base.with(("cell", r, c))
}

/// Margen de cada celda (a los lados, arriba y abajo).
const PAD: egui::Vec2 = egui::vec2(6.0, 3.0);

/// Anchos de columna y altos de fila (sin márgenes).
#[derive(Clone, Default)]
struct Sizes {
    widths: Vec<f32>,
    heights: Vec<f32>,
}

/// Reparte `avail` entre las columnas. `natural`: ancho sin partir renglones; `min`: el de la
/// palabra más larga. Si no caben, se estrechan las más anchas y las cortas quedan como están; si ni
/// así caben, anchos legibles (la tabla se desplaza a los lados).
fn fit_widths(natural: &[f32], min: &[f32], avail: f32, readable: f32) -> Vec<f32> {
    let with_cap = |cap: f32| -> Vec<f32> { natural.iter().zip(min).map(|(n, m)| n.min(cap).max(m.min(*n))).collect() };
    let total = |v: &[f32]| v.iter().sum::<f32>();
    if total(natural) <= avail {
        return natural.to_vec();
    }
    if total(&with_cap(0.0)) > avail {
        return with_cap(readable);
    }
    let (mut lo, mut hi) = (0.0f32, natural.iter().copied().fold(0.0, f32::max));
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if total(&with_cap(mid)) <= avail {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    with_cap(lo)
}

/// Estilo del texto de una celda: el encabezado, en negrita.
fn cell_style(style: &EditorStyle, r: usize) -> EditorStyle {
    let mut s = style.clone();
    if r == 0 {
        s.body_family = style.bold_family.clone();
    }
    s
}

/// Mide la tabla para `avail` puntos de ancho. Se recuerda mientras no cambien el texto, la letra,
/// el ancho ni la celda con el foco (`focused`, la que muestra sus marcas).
fn measure(ui: &Ui, base: Id, grid: &Grid, style: &EditorStyle, avail: f32, focused: Option<(usize, usize)>) -> Sizes {
    // La letra puede cambiar sin cambiar de nombre: una muestra dice si es la misma.
    let sample = [&style.body_family, &style.bold_family].map(|f| {
        let font = FontId::new(style.size, f.clone());
        let g = ui.fonts_mut(|x| x.layout_no_wrap("Mañana gQ 0".into(), font, egui::Color32::BLACK));
        (g.size().x.to_bits(), g.size().y.to_bits())
    });
    let key = egui::util::hash((&grid.rows, sample, style.size.to_bits(), avail.to_bits(), focused));
    let id = base.with("sizes");
    if let Some((k, s)) = ui.data(|d| d.get_temp::<(u64, Sizes)>(id))
        && k == key
    {
        return s;
    }
    let cols = grid.cols();
    let mut natural = vec![style.size * 2.0; cols];
    let mut min = natural.clone();
    for (r, row) in grid.rows.iter().enumerate() {
        let st = cell_style(style, r);
        for ((text, n), m) in row.iter().zip(&mut natural).zip(&mut min) {
            let g = ui.fonts_mut(|f| f.layout_job(crate::layout_job(text, &st, f32::INFINITY, None)));
            // Un punto de más: que el redondeo no parta el renglón.
            *n = n.max(g.size().x.ceil() + 1.0);
            for line in &g.rows {
                let mut word = 0.0f32;
                for gl in &line.glyphs {
                    word = if gl.chr.is_whitespace() { 0.0 } else { word + gl.advance_width };
                    *m = m.max(word.ceil() + 1.0);
                }
            }
        }
    }
    // Una dirección larga sí se parte: no ensancha la columna sin límite.
    for m in &mut min {
        *m = m.min(style.size * 14.0);
    }
    let widths = fit_widths(&natural, &min, avail - cols as f32 * PAD.x * 2.0, style.size * 14.0);
    let mut heights = Vec::with_capacity(grid.rows.len());
    for (r, row) in grid.rows.iter().enumerate() {
        let st = cell_style(style, r);
        let mut h = style.size * crate::LINE_SPACING;
        for (c, (text, w)) in row.iter().zip(&widths).enumerate() {
            let reveal = (focused == Some((r, c))).then_some(0..text.len());
            let g = ui.fonts_mut(|f| f.layout_job(crate::layout_job(text, &st, *w, reveal)));
            h = h.max(g.size().y);
        }
        heights.push(h.ceil());
    }
    let s = Sizes { widths, heights };
    ui.data_mut(|d| d.insert_temp(id, (key, s.clone())));
    s
}

/// Teclas de la celda con el foco (antes de que las vea su campo).
fn cell_keys(
    ui: &Ui,
    grid: &mut Grid,
    (r, c): (usize, usize),
    changed: &mut bool,
) -> Option<Result<(usize, usize), bool>> {
    let rows = grid.rows.len();
    let cols = grid.cols();
    let last_row = r + 1 >= rows;
    let (tab, back, enter, up, down) = ui.input_mut(|i| {
        let back = i.consume_key(Modifiers::SHIFT, Key::Tab);
        let tab = !back && i.consume_key(Modifiers::NONE, Key::Tab);
        let enter = i.consume_key(Modifiers::NONE, Key::Enter);
        let up = i.consume_key(Modifiers::NONE, Key::ArrowUp);
        let down = i.consume_key(Modifiers::NONE, Key::ArrowDown);
        (tab, back, enter, up, down)
    });
    if tab {
        if c + 1 < cols {
            return Some(Ok((r, c + 1)));
        }
        if last_row {
            grid.insert_row(rows);
            *changed = true;
        }
        return Some(Ok((r + 1, 0)));
    }
    if back {
        return match (r, c) {
            (0, 0) => None,
            (r, 0) => Some(Ok((r - 1, cols.saturating_sub(1)))),
            (r, c) => Some(Ok((r, c - 1))),
        };
    }
    if enter {
        if last_row {
            grid.insert_row(rows);
            *changed = true;
        }
        return Some(Ok((r + 1, c)));
    }
    if up {
        return Some(if r == 0 { Err(false) } else { Ok((r - 1, c)) });
    }
    if down {
        return Some(if last_row { Err(true) } else { Ok((r + 1, c)) });
    }
    None
}

/// Barra de la tabla con la celda activa `(r, c)`.
fn toolbar(
    ui: &mut Ui,
    grid: &mut Grid,
    (r, c): (usize, usize),
    changed: &mut bool,
    raw: &mut bool,
) -> Option<(usize, usize)> {
    let mut next = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let small = |ui: &mut Ui, label: &str, tip: &str| ui.small_button(label).on_hover_text(tip).clicked();
        if small(ui, pick("+ Row", "+ Fila"), pick("Add a row below", "Agregar una fila debajo")) {
            grid.insert_row(r + 1);
            *changed = true;
            next = Some((r + 1, c));
        }
        if r >= 1 && small(ui, pick("− Row", "− Fila"), pick("Remove this row", "Quitar esta fila")) {
            grid.remove_row(r);
            *changed = true;
            next = Some((r.min(grid.rows.len().saturating_sub(1)), c));
        }
        if small(
            ui,
            pick("+ Column", "+ Columna"),
            pick("Add a column to the right", "Agregar una columna a la derecha"),
        ) {
            grid.insert_col(c + 1);
            *changed = true;
            next = Some((r, c + 1));
        }
        if grid.cols() > 1
            && small(ui, pick("− Column", "− Columna"), pick("Remove this column", "Quitar esta columna"))
        {
            grid.remove_col(c);
            *changed = true;
            next = Some((r, c.min(grid.cols().saturating_sub(1))));
        }
        ui.separator();
        let cur = grid.align.get(c).copied().unwrap_or_default();
        for (a, label, tip) in [
            (Align::Left, pick("Left", "Izq."), pick("Align the column left", "Alinear la columna a la izquierda")),
            (Align::Center, pick("Center", "Centro"), pick("Center the column", "Centrar la columna")),
            (Align::Right, pick("Right", "Der."), pick("Align the column right", "Alinear la columna a la derecha")),
        ] {
            if ui.selectable_label(cur == a, label).on_hover_text(tip).clicked() {
                // Volver a pulsar la alineación activa la quita.
                if let Some(x) = grid.align.get_mut(c) {
                    *x = if cur == a { Align::None } else { a };
                }
                *changed = true;
                next = Some((r, c));
            }
        }
        ui.separator();
        if small(ui, "Markdown", pick("Edit the table as Markdown", "Editar la tabla como Markdown")) {
            *raw = true;
        }
    });
    next
}

/// Dibuja la tabla. `focus_to`: celda que toma el foco este cuadro; `bar`: mostrar la barra con
/// esa celda activa. `select`: lo que se selecciona en `focus_to` (si no, el cursor va al final).
pub(crate) fn show(
    ui: &mut Ui,
    base: Id,
    grid: &Grid,
    style: &EditorStyle,
    focus_to: Option<(usize, usize)>,
    select: Option<(usize, usize)>,
    bar: Option<(usize, usize)>,
) -> TableOut {
    let mut g = grid.clone();
    let mut changed = false;
    let mut raw = false;
    let mut act = None;
    let mut focus_next = None;
    let rows = g.rows.len();
    let cols = g.cols();
    let mut focused = None;
    'find: for r in 0..rows {
        for c in 0..cols {
            if ui.memory(|m| m.has_focus(cell_id(base, r, c))) {
                focused = Some((r, c));
                break 'find;
            }
        }
    }
    if let Some(rc) = focused {
        match cell_keys(ui, &mut g, rc, &mut changed) {
            Some(Ok(to)) => focus_next = Some(to),
            Some(Err(down)) => act = Some(TableAct::Leave(down)),
            None => {}
        }
    }
    let top = ui.cursor().min;
    // Al leer no hay barra. Al editar aparece al soltar el botón: si empujara la tabla con el botón
    // apretado, el clic (en un enlace, el del menú) caería en otra parte.
    let bar_id = base.with("table-bar");
    let shown = ui.data(|d| d.get_temp::<bool>(bar_id)).unwrap_or(false);
    let bar = focused
        .or(bar)
        .filter(|_| !crate::reading(ui) && (shown || !ui.input(|i| i.pointer.any_down() || i.pointer.any_released())));
    ui.data_mut(|d| d.insert_temp(bar_id, bar.is_some()));
    if let Some(rc) = bar
        && let Some(n) = toolbar(ui, &mut g, rc, &mut changed, &mut raw)
    {
        focus_next = Some(n);
    }
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let body = FontId::new(style.size, style.body_family.clone());
    let head = FontId::new(style.size, style.bold_family.clone());
    egui::ScrollArea::horizontal().id_salt(base.with("hscroll")).auto_shrink([false, true]).show(ui, |ui| {
        let sizes = measure(ui, base, &g, style, (ui.available_width() - border.width).floor(), focused);
        let outer = egui::vec2(
            sizes.widths.iter().map(|w| w + 2.0 * PAD.x).sum::<f32>(),
            sizes.heights.iter().map(|h| h + 2.0 * PAD.y).sum::<f32>(),
        );
        let (_, area) = ui.allocate_space(outer + egui::Vec2::splat(border.width));
        let mut y = area.top() + border.width / 2.0;
        for (r, h) in sizes.heights.iter().enumerate() {
            let mut x = area.left() + border.width / 2.0;
            let style = cell_style(style, r);
            for (c, w) in sizes.widths.iter().enumerate() {
                let id = cell_id(base, r, c);
                let align = match g.align.get(c).copied().unwrap_or_default() {
                    Align::Center => egui::Align2::CENTER_TOP,
                    Align::Right => egui::Align2::RIGHT_TOP,
                    _ => egui::Align2::LEFT_TOP,
                };
                // El sitio de cada celda está fijado de antemano: ninguna depende de lo que dejó la
                // anterior (una que se salía de la vista quedaba sin ancho y se partía letra por letra).
                let rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(*w, *h) + 2.0 * PAD);
                x = rect.right();
                let fill = if r == 0 { style.code_bg } else { egui::Color32::TRANSPARENT };
                ui.painter().rect(rect, 0.0, fill, border, egui::StrokeKind::Middle);
                let Some(text) = g.rows.get_mut(r).and_then(|row| row.get_mut(c)) else { continue };
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink2(PAD)), |ui| {
                    // El Markdown de la celda con estilo (las marcas se ocultan fuera de la celda
                    // activa).
                    let reveal = ui.memory(|m| m.has_focus(id)).then_some(0..text.len());
                    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
                        ui.fonts_mut(|f| f.layout_job(crate::layout_job(buf.as_str(), &style, wrap, reveal.clone())))
                    };
                    let out = egui::TextEdit::singleline(text)
                        .id(id)
                        .frame(egui::Frame::NONE)
                        .font(if r == 0 { head.clone() } else { body.clone() })
                        .align(align)
                        .desired_width(*w)
                        .min_size(egui::vec2(*w, *h))
                        .layouter(&mut layouter)
                        .show(ui);
                    let name = format!("{} {}, {} {}", pick("Row", "Fila"), r + 1, pick("column", "columna"), c + 1);
                    out.response
                        .response
                        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, name.clone()));
                    if out.response.response.changed() {
                        changed = true;
                    }
                    changed |= crate::text_menu(ui, id, text, None, &out);
                    crate::follow_links(ui, text, &out);
                    if focus_to == Some((r, c)) {
                        ui.memory_mut(|m| m.request_focus(id));
                        let mut st = out.state;
                        let end = text.chars().count();
                        let (a, b) = select.unwrap_or((end, end));
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(a.min(end)),
                            egui::text::CCursor::new(b.min(end)),
                        )));
                        st.store(ui.ctx(), id);
                    }
                });
            }
            y += h + 2.0 * PAD.y;
        }
    });
    let rect = egui::Rect::from_min_max(top, egui::pos2(ui.max_rect().right(), ui.cursor().min.y));
    if raw {
        act = Some(TableAct::Raw);
    } else if changed && act.is_none() {
        act = Some(TableAct::Changed(g.to_markdown()));
    }
    // Una celda que ya no existe (se quitó su fila o columna) no se enfoca.
    let focus_next = focus_next.filter(|&(r, c)| r < g.rows.len() && c < g.cols());
    TableOut { act, focused, focus_next, rect }
}

#[cfg(test)]
mod tests {
    use super::fit_widths;

    #[test]
    fn widths_shrink_only_the_wide_columns() {
        let min = [40.0, 50.0, 60.0];
        assert_eq!(fit_widths(&[50.0, 80.0, 90.0], &min, 300.0, 200.0), [50.0, 80.0, 90.0], "cabe: sin tocar");
        let w = fit_widths(&[50.0, 400.0, 300.0], &min, 300.0, 200.0);
        assert_eq!(w.first(), Some(&50.0), "la corta no se estrecha");
        let total: f32 = w.iter().sum();
        assert!((299.0..=300.0).contains(&total), "llena el ancho: {w:?}");
        let w = fit_widths(&[50.0, 400.0, 300.0], &min, 100.0, 200.0);
        assert_eq!(w, [50.0, 200.0, 200.0], "ni con el mínimo cabe: se desplaza");
    }
}
