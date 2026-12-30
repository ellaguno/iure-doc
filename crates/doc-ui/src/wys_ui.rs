//! UX-37: lo que hace el campo con las marcas ocultas ([`crate::wys`]): las teclas que no deben
//! romperlas (antes de que las vea el `TextEdit`), el cursor que no descansa dentro de ellas
//! (después) y el emergente de los enlaces, que es donde se ve y se cambia su dirección ahora que
//! `[texto](dirección)` no se muestra nunca.

use std::sync::Arc;

use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{Id, Key, Modifiers, Ui};
use iure_doc::edit;
use iurefficient_ui::lang::pick;

use crate::wys::{Guard, Marks, hop_back};

fn hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

fn byte_of(text: &str, ci: usize) -> usize {
    text.char_indices().nth(ci).map_or(text.len(), |(b, _)| b)
}

fn char_of(text: &str, byte: usize) -> usize {
    text.get(..byte).map_or(0, |s| s.chars().count())
}

/// Las marcas del texto del campo `id` (se recalculan solo cuando cambia).
pub(crate) fn marks_of(ui: &Ui, id: Id, text: &str) -> Arc<Marks> {
    let key = id.with("wys-marks");
    let h = hash(text);
    if let Some((k, m)) = ui.data(|d| d.get_temp::<(u64, Arc<Marks>)>(key))
        && k == h
    {
        return m;
    }
    let m = Arc::new(crate::marks(text));
    ui.data_mut(|d| d.insert_temp(key, (h, Arc::clone(&m))));
    m
}

/// Lo que una app (o la barra) pide al campo que tiene el cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    /// Poner o quitar unas marcas (`**`, `*`, `~~`, `` ` ``).
    Wrap(String),
    /// Lo siguiente que se escriba va entre estas dos marcas (un color).
    Around(String, String),
    /// Abrir el emergente del enlace.
    Link,
}

fn request_id(id: Id) -> Id {
    id.with("wys-request")
}

/// Deja una petición para el campo `id`: la atiende al dibujarse.
pub(crate) fn request(ctx: &egui::Context, id: Id, r: Request) {
    ctx.data_mut(|d| d.insert_temp(request_id(id), Some(r)));
    ctx.request_repaint();
}

/// Un espacio que salió de una negrita: si se sigue escribiendo, vuelve dentro.
#[derive(Clone, Debug)]
struct Carry {
    hash: u64,
    caret: usize,
    at: usize,
    gap: usize,
}

/// Formato pedido sin selección (Ctrl+B): lo siguiente que se escriba lo lleva. Así no hace falta
/// meter un `****` vacío, que se vería.
#[derive(Clone, Debug)]
struct Pending {
    hash: u64,
    caret: usize,
    open: String,
    close: String,
}

#[derive(Clone, Debug, Default)]
struct State {
    carry: Option<Carry>,
    pending: Option<Pending>,
}

fn put_cursor(ui: &Ui, id: Id, text: &str, secondary: usize, primary: usize) {
    let mut s = TextEditState::load(ui.ctx(), id).unwrap_or_default();
    s.cursor.set_char_range(Some(CCursorRange::two(
        CCursor::new(char_of(text, secondary)),
        CCursor::new(char_of(text, primary)),
    )));
    s.store(ui.ctx(), id);
}

fn key_down(ui: &Ui, key: Key, shift_ok: bool) -> bool {
    ui.input(|i| {
        i.events.iter().any(|e| {
            matches!(e, egui::Event::Key { key: k, pressed: true, modifiers: m, .. }
                if *k == key && !m.command && !m.ctrl && !m.alt && !m.mac_cmd && (shift_ok || !m.shift))
        })
    })
}

fn eat_key(ui: &Ui, key: Key) {
    ui.input_mut(|i| {
        i.events.retain(|e| !matches!(e, egui::Event::Key { key: k, pressed: true, .. } if *k == key));
    });
}

fn eat_text(ui: &Ui) {
    ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(_))));
}

/// Antes del campo: las teclas que tocarían una marca oculta. Devuelve si cambió el texto y, si se
/// pidió el emergente del enlace, lo elegido (bytes). `menu`: hay un menú (`/`, `[[`) abierto y las teclas son suyas.
pub(crate) fn pre_keys(ui: &Ui, id: Id, text: &mut String, menu: bool) -> (bool, Option<(usize, usize)>) {
    let req = ui.data_mut(|d| d.remove_temp::<Option<Request>>(request_id(id))).flatten();
    let focused = ui.memory(|m| m.has_focus(id));
    if !focused && req.is_none() {
        return (false, None);
    }
    let Some(range) = TextEditState::load(ui.ctx(), id).and_then(|s| s.cursor.char_range()) else {
        return (false, None);
    };
    let (pc, sc) = (range.primary.index.0, range.secondary.index.0);
    let (mut a, mut b) = (byte_of(text, pc.min(sc)), byte_of(text, pc.max(sc)));
    let state_id = id.with("wys-state");
    let mut st = ui.data(|d| d.get_temp::<State>(state_id)).unwrap_or_default();
    let h0 = hash(text);
    if st.carry.as_ref().is_some_and(|c| c.hash != h0 || c.caret != a || a != b) {
        st.carry = None;
    }
    if st.pending.as_ref().is_some_and(|p| p.hash != h0 || p.caret != a || a != b) {
        st.pending = None;
    }
    let mut changed = false;
    let mut marks = marks_of(ui, id, text);

    // Formato: Ctrl+B, Ctrl+I, Ctrl+Mayús+X, o la barra.
    let shift_cmd = Modifiers { shift: true, ..Modifiers::COMMAND };
    let mut want_link = req == Some(Request::Link);
    if let Some(Request::Around(open, close)) = req {
        if a == b {
            st.pending = Some(Pending { hash: h0, caret: a, open, close });
            ui.data_mut(|d| d.insert_temp(state_id, st));
        }
        return (false, None);
    }
    let mut wrap: Option<String> = match req {
        Some(Request::Wrap(m)) => Some(m),
        _ => None,
    };
    if focused && wrap.is_none() {
        ui.input_mut(|i| {
            if i.consume_key(shift_cmd, Key::X) {
                wrap = Some("~~".into());
            } else if i.consume_key(shift_cmd, Key::K) {
                want_link = true;
            } else if i.consume_key(Modifiers::COMMAND, Key::B) {
                wrap = Some("**".into());
            } else if i.consume_key(Modifiers::COMMAND, Key::I) {
                wrap = Some("*".into());
            }
        });
    }
    if let Some(mark) = wrap.filter(|m| !m.is_empty()) {
        if a != b {
            // A lo que se ve, línea por línea.
            if let Some((t, x, y)) = marks.restyle(text, a, b, &crate::wys::Style::Mark(&mark)) {
                *text = t;
                changed = true;
                put_cursor(ui, id, text, x, y);
            }
        } else if st.carry.take().is_some() {
            // Ya fuera de la negrita (el espacio se quedó fuera): se deja de escribir en ella.
        } else if st.pending.as_ref().is_some_and(|p| p.open == mark) {
            st.pending = None;
        } else if let Some(out) = marks.exit_of(text, a, &mark) {
            // Al final de la negrita: otra vez Ctrl+B sale de ella.
            put_cursor(ui, id, text, out, out);
        } else if !marks.inside_mark(text, a, &mark) {
            st.pending = Some(Pending { hash: h0, caret: a, open: mark.clone(), close: mark });
        }
        ui.data_mut(|d| d.insert_temp(state_id, st));
        return (changed, want_link.then_some((a, b)));
    }
    if !focused || menu {
        ui.data_mut(|d| d.insert_temp(state_id, st));
        return (changed, want_link.then_some((a, b)));
    }

    let mut bksp = key_down(ui, Key::Backspace, false);
    let mut del = key_down(ui, Key::Delete, false);
    let enter = key_down(ui, Key::Enter, true);
    let (cut, paste, typed) = ui.input(|i| {
        let typed = i.events.iter().find_map(|e| match e {
            egui::Event::Text(t) => Some(t.clone()),
            _ => None,
        });
        (
            i.events.iter().any(|e| matches!(e, egui::Event::Cut)),
            i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))),
            typed,
        )
    });

    // Con selección: lo que la quita (borrar, cortar, escribir o pegar encima) no deja medias marcas.
    if a != b
        && (bksp || del || cut || paste || enter || typed.is_some())
        && let Some((t, c)) = marks.remove(text, a, b, a)
    {
        if cut {
            ui.ctx().copy_text(text.get(a..b).unwrap_or("").to_string());
            ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Cut)));
        }
        if bksp {
            eat_key(ui, Key::Backspace);
        }
        if del {
            eat_key(ui, Key::Delete);
        }
        (bksp, del) = (false, false);
        *text = t;
        changed = true;
        (a, b) = (c, c);
        put_cursor(ui, id, text, a, b);
        marks = marks_of(ui, id, text);
    }
    // Retroceso sobre el espacio que salió de una negrita: se borra y el cursor vuelve dentro de
    // ella (donde estaba antes del espacio).
    if a == b
        && bksp
        && let Some(c) = st.carry.take()
        && a > c.gap
        && text.get(a - 1..a) == Some(" ")
    {
        text.remove(a - 1);
        eat_key(ui, Key::Backspace);
        bksp = false;
        changed = true;
        a -= 1;
        if a == c.gap {
            a = c.at;
        } else {
            st.carry = Some(Carry { hash: hash(text), caret: a, ..c });
        }
        b = a;
        put_cursor(ui, id, text, a, a);
        marks = marks_of(ui, id, text);
    }
    if a == b {
        let guard = if bksp {
            Some((Key::Backspace, marks.backspace(text, a)))
        } else if del {
            Some((Key::Delete, marks.delete(text, a)))
        } else {
            None
        };
        match guard {
            Some((key, Guard::Eat)) => eat_key(ui, key),
            Some((key, Guard::Edit(t, c))) => {
                eat_key(ui, key);
                *text = t;
                changed = true;
                a = c;
                put_cursor(ui, id, text, a, a);
                marks = marks_of(ui, id, text);
            }
            Some((_, Guard::Pass)) | None => {}
        }
        if enter && let Some((t, c)) = marks.enter(text, a) {
            if t != *text {
                *text = t;
                changed = true;
                marks = marks_of(ui, id, text);
            }
            a = c;
            put_cursor(ui, id, text, a, a);
        }
        if let Some(t) = typed {
            let word = !t.trim().is_empty() && !t.contains(['\n', '\r']);
            if let Some(p) = st.pending.take() {
                if word {
                    // Lo primero que se escribe tras Ctrl+B: ya con sus marcas.
                    let ins = format!("{}{t}{}", p.open, p.close);
                    if text.is_char_boundary(a) {
                        text.insert_str(a, &ins);
                        eat_text(ui);
                        changed = true;
                        a += p.open.len() + t.len();
                        put_cursor(ui, id, text, a, a);
                    }
                }
            } else if let Some(c) = st.carry.take() {
                if t == " " && text.is_char_boundary(a) {
                    text.insert(a, ' ');
                    eat_text(ui);
                    changed = true;
                    a += 1;
                    put_cursor(ui, id, text, a, a);
                    st.carry = Some(Carry { hash: hash(text), caret: a, ..c });
                } else if word && let Some((n, cur)) = hop_back(text, c.at, c.gap, a) {
                    // Se sigue escribiendo: el espacio vuelve dentro y la negrita continúa.
                    *text = n;
                    changed = true;
                    a = cur;
                    put_cursor(ui, id, text, a, a);
                }
            } else if t == " "
                && let Some((pos, hop)) = marks.space(a)
                && text.is_char_boundary(pos)
            {
                // Un espacio pegado por dentro a `**` la rompería: va fuera.
                text.insert(pos, ' ');
                eat_text(ui);
                changed = true;
                a = pos + 1;
                put_cursor(ui, id, text, a, a);
                if let Some((at, gap)) = hop {
                    st.carry = Some(Carry { hash: hash(text), caret: a, at, gap });
                }
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(state_id, st));
    (changed, want_link.then_some((a, b)))
}

/// La flecha horizontal de este cuadro (antes de que la vea el campo): `Some(true)` derecha.
pub(crate) fn arrow(ui: &Ui) -> Option<bool> {
    ui.input(|i| {
        i.events.iter().find_map(|e| match e {
            egui::Event::Key { key: Key::ArrowRight, pressed: true, .. } => Some(true),
            egui::Event::Key { key: Key::ArrowLeft, pressed: true, .. } => Some(false),
            _ => None,
        })
    })
}

/// Después del campo: si el cursor se movió (sin cambiar el texto) y quedó en unas marcas
/// ocultas, va a su sitio. `prev`: el cursor antes del campo (carácter).
pub(crate) fn settle(
    ui: &Ui,
    id: Id,
    text: &str,
    out: &egui::text_edit::TextEditOutput,
    prev: Option<usize>,
    dir: Option<bool>,
) {
    if !ui.memory(|m| m.has_focus(id)) {
        return;
    }
    let Some(r) = out.cursor_range else { return };
    let now = r.primary.index.0;
    if prev == Some(now) {
        return;
    }
    let marks = marks_of(ui, id, text);
    if marks.stretches.is_empty() {
        return;
    }
    let nb = byte_of(text, now);
    let to = marks.moved(text, prev.map(|p| byte_of(text, p)), nb, dir);
    if to != nb {
        let secondary = if r.primary.index == r.secondary.index { to } else { byte_of(text, r.secondary.index.0) };
        put_cursor(ui, id, text, secondary, to);
        ui.ctx().request_repaint();
    }
}

/// Un enlace en edición en el emergente.
#[derive(Clone, Debug)]
struct LinkEdit {
    hash: u64,
    range: (usize, usize),
    label: String,
    url: String,
    fresh: bool,
    existing: bool,
}

#[derive(Clone, Debug, Default)]
struct LinkState {
    edit: Option<LinkEdit>,
    rect: Option<egui::Rect>,
    shown: bool,
}

/// ¿Está abierto el emergente que edita un enlace del campo `id`?
pub(crate) fn editing_link(ui: &Ui, id: Id) -> bool {
    ui.data(|d| d.get_temp::<LinkState>(id.with("wys-link"))).is_some_and(|s| s.edit.is_some())
}

/// `[texto](dirección)` listo para el documento (sin dirección, solo el texto).
pub(crate) fn link_markdown(label: &str, url: &str) -> String {
    let url: String = url.trim().chars().filter(|c| !c.is_control()).collect::<String>().replace(' ', "%20");
    let label: String = label.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
    let label = if label.trim().is_empty() { url.clone() } else { label };
    if url.is_empty() {
        label
    } else if url.contains(['(', ')']) {
        format!("[{label}](<{url}>)")
    } else {
        format!("[{label}]({url})")
    }
}

/// Después del campo: la tarjeta del enlace bajo el cursor (su dirección, abrir, editar, quitar) y
/// el emergente para editarlo o crear uno (`want`: se pidió con Ctrl+Mayús+K o la barra). `true`
/// si cambió el texto.
pub(crate) fn link_ui(
    ui: &Ui,
    id: Id,
    text: &mut String,
    out: &egui::text_edit::TextEditOutput,
    want: Option<(usize, usize)>,
    reading: bool,
) -> bool {
    let state_id = id.with("wys-link");
    let mut st = ui.data(|d| d.get_temp::<LinkState>(state_id)).unwrap_or_default();
    let idle = st.edit.is_none() && !st.shown && want.is_none();
    let focused = ui.memory(|m| m.has_focus(id));
    if idle && (!focused || !text.contains("](")) {
        return false;
    }
    let h = hash(text);
    let range = TextEditState::load(ui.ctx(), id).and_then(|s| s.cursor.char_range());
    let sel = range.map(|r| {
        let (p, s) = (r.primary.index.0, r.secondary.index.0);
        (byte_of(text, p.min(s)), byte_of(text, p.max(s)))
    });
    let marks = marks_of(ui, id, text);
    // Lo elegido al pedirlo: el clic en la barra le quita el foco al campo y ya no lo tendría.
    if st.edit.is_none()
        && !reading
        && let Some((a, b)) = want.filter(|(a, b)| text.is_char_boundary(*a) && text.is_char_boundary(*b))
    {
        if let Some(l) = marks.link_at(text, a).or_else(|| marks.link_at(text, b)) {
            st.edit = Some(LinkEdit {
                hash: h,
                range: (l.whole.start, l.whole.end),
                label: text.get(l.label.clone()).unwrap_or("").to_string(),
                url: text.get(l.url.clone()).unwrap_or("").to_string(),
                fresh: true,
                existing: true,
            });
        } else {
            // Un enlace no cruza líneas: lo elegido de la primera, sin su viñeta.
            let ls = text.get(..a).and_then(|t| t.rfind('\n')).map_or(0, |i| i + 1);
            let line = text.get(ls..).and_then(|t| t.split('\n').next()).unwrap_or("");
            let (a, b) = if a < b { (a.max(ls + edit::body_start(line)), b.min(ls + line.len())) } else { (a, b) };
            let b = b.max(a);
            st.edit = Some(LinkEdit {
                hash: h,
                range: (a, b),
                label: text.get(a..b).unwrap_or("").to_string(),
                url: String::new(),
                fresh: true,
                existing: false,
            });
        }
    }
    if st.edit.as_ref().is_some_and(|e| e.hash != h) {
        st.edit = None;
    }
    let anchor_of = |byte: usize| {
        let pos = out.galley.pos_from_cursor(CCursor::new(char_of(text, byte)));
        out.galley_pos + pos.left_bottom().to_vec2() + egui::vec2(0.0, 4.0)
    };
    let pointer_in = |r: Option<egui::Rect>| {
        r.is_some_and(|r| {
            ui.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()).is_some_and(|p| r.expand(2.0).contains(p)))
        })
    };
    let mut changed = false;
    let c = iurefficient_ui::theme::colors(ui);

    if let Some(mut ed) = st.edit.take() {
        // Emergente de edición: texto y dirección.
        let (mut accept, mut cancel, mut unlink) = (false, false, false);
        let area = egui::Area::new(id.with("wys-link-edit"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor_of(ed.range.0))
            .constrain(true)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(320.0);
                    let url_id = id.with("wys-link-url");
                    let mut lost = false;
                    egui::Grid::new(id.with("wys-link-grid")).num_columns(2).show(ui, |ui| {
                        ui.label(pick("Text", "Texto"));
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut ed.label)
                                .id(id.with("wys-link-label"))
                                .desired_width(230.0),
                        );
                        lost |= r.lost_focus();
                        ui.end_row();
                        ui.label(pick("Address", "Dirección"));
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut ed.url)
                                .id(url_id)
                                .hint_text("https://")
                                .desired_width(230.0),
                        );
                        lost |= r.lost_focus();
                        ui.end_row();
                    });
                    if ed.fresh {
                        ui.memory_mut(|m| m.request_focus(url_id));
                    }
                    accept = lost && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.horizontal(|ui| {
                        accept |= ui.button(pick("Apply", "Aceptar")).clicked();
                        cancel = ui.button(pick("Cancel", "Cancelar")).clicked();
                        if ed.existing {
                            unlink = ui
                                .button(pick("Remove link", "Quitar enlace"))
                                .on_hover_text(pick("The text stays", "El texto se queda"))
                                .clicked();
                        }
                    });
                });
            });
        let rect = area.response.rect;
        cancel |= ui.input(|i| i.key_pressed(Key::Escape));
        // Un clic fuera lo cierra sin cambiar nada.
        cancel |= !ed.fresh
            && ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p)));
        ed.fresh = false;
        if accept || unlink {
            let new = link_markdown(&ed.label, if unlink { "" } else { &ed.url });
            if text.is_char_boundary(ed.range.0) && text.is_char_boundary(ed.range.1) && ed.range.0 <= ed.range.1 {
                text.replace_range(ed.range.0..ed.range.1, &new);
                changed = true;
                let end = ed.range.0 + new.len();
                put_cursor(ui, id, text, end, end);
            }
            ui.memory_mut(|m| m.request_focus(id));
        } else if cancel {
            ui.memory_mut(|m| m.request_focus(id));
        } else {
            st.edit = Some(ed);
        }
        st.shown = false;
        st.rect = Some(rect);
        ui.data_mut(|d| d.insert_temp(state_id, st));
        return changed;
    }

    // Tarjeta: con el cursor (sin selección) en un enlace.
    let in_card = st.shown && pointer_in(st.rect);
    // Con el menú del clic derecho abierto, la tarjeta estorba (ofrece lo mismo encima de él).
    let menu = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&out.response.response));
    let link = sel
        .filter(|(a, b)| a == b && !reading && !menu && (focused || in_card) && !crate::suggest::is_open(ui, id))
        .and_then(|(a, _)| marks.link_at(text, a));
    let Some(l) = link else {
        if st.shown {
            st.shown = false;
            ui.data_mut(|d| d.insert_temp(state_id, st));
        }
        return false;
    };
    let url = text.get(l.url.clone()).unwrap_or("").to_string();
    let label = text.get(l.label.clone()).unwrap_or("").to_string();
    let (mut open, mut copy, mut edit_it, mut remove) = (false, false, false, false);
    let area = egui::Area::new(id.with("wys-link-card"))
        .order(egui::Order::Foreground)
        .fixed_pos(anchor_of(l.whole.start))
        .constrain(true)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let mut shown: String = url.chars().take(48).collect();
                    if shown.len() < url.len() {
                        shown.push('…');
                    }
                    ui.label(egui::RichText::new(shown).color(c.text_muted).small()).on_hover_text(&url);
                    open = ui.small_button(pick("Open", "Abrir")).clicked();
                    copy = ui.small_button(pick("Copy", "Copiar")).clicked();
                    edit_it = ui.small_button(pick("Edit", "Editar")).clicked();
                    remove = ui
                        .small_button(pick("Remove", "Quitar"))
                        .on_hover_text(pick("Remove the link; the text stays", "Quitar el enlace; el texto se queda"))
                        .clicked();
                });
            });
        });
    st.rect = Some(area.response.rect);
    st.shown = true;
    if open {
        if let Some(dest) = crate::link_at(text, l.label.start).or_else(|| crate::link_at(text, l.whole.start)) {
            ui.data_mut(|d| d.insert_temp(crate::link_slot(), dest));
        }
        ui.memory_mut(|m| m.request_focus(id));
    } else if copy {
        ui.ctx().copy_text(url);
        ui.memory_mut(|m| m.request_focus(id));
    } else if edit_it {
        st.edit =
            Some(LinkEdit { hash: h, range: (l.whole.start, l.whole.end), label, url, fresh: true, existing: true });
        st.shown = false;
    } else if remove {
        text.replace_range(l.whole.clone(), &label);
        changed = true;
        let end = l.whole.start + label.len();
        put_cursor(ui, id, text, end, end);
        ui.memory_mut(|m| m.request_focus(id));
        st.shown = false;
    }
    ui.data_mut(|d| d.insert_temp(state_id, st));
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_written_as_markdown() {
        assert_eq!(link_markdown("aquí", " https://x.mx "), "[aquí](https://x.mx)");
        assert_eq!(link_markdown("", "https://x.mx"), "[https://x.mx](https://x.mx)");
        assert_eq!(link_markdown("solo texto", ""), "solo texto");
        assert_eq!(link_markdown("a", "https://x.mx/a b"), "[a](https://x.mx/a%20b)");
        assert_eq!(link_markdown("a", "https://x.mx/(b)"), "[a](<https://x.mx/(b)>)");
        assert_eq!(link_markdown("dos\nlíneas", "u"), "[dos líneas](u)");
    }
}
