//! S1.12: `DocEditor` **por bloques**, para documentos largos (IureEditor 2.0).
//!
//! Con un solo `TextEdit`, egui vuelve a maquetar todo el texto en cada tecla: ~40 ms con 100
//! páginas. Aquí el texto se parte en sus bloques de primer nivel ([`iure_doc::chunks`]) y cada uno
//! es su propio campo con su caché de dibujo; solo se dibujan los que se ven (más una pantalla
//! arriba y abajo), los demás ocupan su alto medido o estimado. Teclear rehace solo el bloque
//! editado.
//!
//! Cada bloque guarda su texto sin el espacio final (`content`) y ese espacio aparte (`sep`):
//! juntos dan el documento byte a byte, así que abrir y guardar sin tocar nada no lo cambia.
//!
//! Entre bloques: **Intro** al final de un bloque abre uno nuevo debajo (dentro de una lista sigue
//! la lista); **Retroceso** al inicio lo une con el anterior y **Supr** al final con el siguiente;
//! las flechas pasan de un bloque a otro. Un bloque que al editarse queda en varios (pegar, dos
//! Intro seguidos) se parte solo.
//!
//! **Deshacer y rehacer** (Ctrl+Z, Ctrl+Mayús+Z o Ctrl+Y) son del documento entero
//! ([`crate::history`]): deshacen también partir, unir y crear bloques, y lo tecleado seguido es un
//! solo paso.
//!
//! **Selección que cruza bloques** ([`crate::span`]): Ctrl+A, Mayús+flechas en el borde de un
//! bloque, Mayús+clic en otro bloque o arrastrar de un bloque a otro. Mientras existe, el editor
//! toma copiar, cortar, pegar, borrar, teclear encima, Intro y Mayús+flechas (por líneas del
//! texto); Esc, una flecha o un clic la quitan. La pinta el editor sobre cada bloque visible.
//!
//! **Tablas en su lugar** ([`crate::table_ui`]): un bloque que es una tabla se ve como cuadrícula
//! de celdas; solo se reescribe (con las columnas alineadas) si se cambia.
//!
//! **Diagramas en su lugar** ([`crate::diagrams`], con [`show_with`]): los bloques que la app sabe
//! dibujar se ven como imagen; un clic o entrar con las flechas muestra su código.
//!
//! **Imágenes en su lugar** ([`crate::images`]): un párrafo que es solo una imagen local se ve como
//! la imagen (con [`crate::LocalImages`] entre los dibujantes). Pegar una imagen (Ctrl+V) o soltar
//! archivos de imagen sobre el editor las guarda con [`Hooks::images`] y las inserta en su propio
//! bloque.
//!
//! **Pegar HTML como Markdown** ([`crate::paste`], con [`Hooks::paste`]): lo copiado de la web,
//! Word o Google Docs se pega con su estructura; en un bloque de código, el texto plano.
//!
//! **Corrector ortográfico** ([`crate::spell`], con [`Hooks::spell`]): subraya en rojo las palabras
//! mal escritas (no la que se está tecleando); clic derecho: sugerencias, agregar al diccionario
//! personal, ignorar.
//!
//! **Buscar y reemplazar** ([`crate::find`]): Ctrl+F / Ctrl+H abren una barra arriba del editor;
//! las coincidencias se resaltan en los bloques visibles (los diagramas y tablas se tiñen) y el
//! editor se desplaza hasta la actual; Esc la deja seleccionada en el texto.
//!
//! **Resaltado de sintaxis** ([`crate::highlight`]): los bloques de código con lenguaje se colorean
//! con los colores del tema.

use iurefficient_ui::icons::{self, Icon};
use std::hash::{Hash, Hasher};

use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{Id, Key, Ui};
use iure_doc::edit;

use std::sync::Arc;

use iure_doc::table::Grid;

use crate::diagrams::{DiagramRenderer, View};
use crate::paste::PasteSource;
use crate::table_ui::{self, TableAct};
use crate::{EditorStyle, Output, cached_galley, field, span, style_key};

/// Un bloque del editor.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Chunk {
    /// Identidad estable (estado del campo: cursor, deshacer).
    pub(crate) uid: u64,
    /// El texto del bloque, sin el espacio que lo sigue.
    pub(crate) content: String,
    /// El espacio que lo sigue (saltos de línea).
    pub(crate) sep: String,
    /// Creado en el editor (Intro al final de un bloque): vacío no escribe nada y, con texto, va
    /// separado del anterior por una línea en blanco.
    pub(crate) born: bool,
    /// Alto (medido, o estimado mientras no se ha dibujado) y el ancho con que se calculó.
    height: f32,
    width: f32,
    /// Una tabla que se edita como Markdown (vuelve a cuadrícula al dejarla).
    raw: bool,
}

/// Nivel del título con que empieza un bloque (`# …` a `###### …`); 0 si no es título.
fn heading_level(content: &str) -> usize {
    let t = content.trim_start_matches(' ');
    let n = t.chars().take_while(|&c| c == '#').count();
    let rest = t.get(n..).unwrap_or("");
    if (1..=6).contains(&n) && (rest.is_empty() || rest.starts_with([' ', '\t'])) { n } else { 0 }
}

/// Texto y espacio final de un trozo: el texto acaba al final de la línea de su último carácter
/// visible (los espacios de esa línea, que pueden ser un salto forzado, se quedan).
fn split_ws(piece: &str) -> (String, String) {
    // Un bloque de código sin cerrar se sigue escribiendo: sus saltos finales son suyos (si no,
    // Intro tras la cerca se perdería).
    if unclosed_fence(piece) {
        return (piece.to_string(), String::new());
    }
    let Some((i, c)) = piece.char_indices().rev().find(|(_, c)| !c.is_whitespace()) else {
        return (String::new(), piece.to_string());
    };
    let after = i + c.len_utf8();
    let mut end = piece.get(after..).and_then(|t| t.find('\n')).map_or(piece.len(), |n| after + n);
    if end > after && piece.get(end - 1..end) == Some("\r") {
        end -= 1;
    }
    (piece.get(..end).unwrap_or("").to_string(), piece.get(end..).unwrap_or("").to_string())
}

/// ¿Empieza con una cerca de código (```` ``` ```` o `~~~`) que no se cierra?
fn unclosed_fence(piece: &str) -> bool {
    let mut lines = piece.lines();
    let Some(first) = lines.next().map(str::trim_start) else { return false };
    let Some(ch) = first.chars().next().filter(|c| *c == '`' || *c == '~') else { return false };
    let n = first.chars().take_while(|c| *c == ch).count();
    if n < 3 {
        return false;
    }
    !lines.any(|l| {
        let t = l.trim();
        t.chars().take_while(|c| *c == ch).count() >= n && t.chars().all(|c| c == ch)
    })
}

/// Los bloques de un documento y las operaciones entre ellos (sin egui).
#[derive(Clone, Debug, Default)]
pub(crate) struct Blocks {
    pub(crate) chunks: Vec<Chunk>,
    next_uid: u64,
}

/// Dónde poner el cursor: bloque (`uid`) y posición en caracteres.
pub(crate) type Focus = (u64, usize);

impl Blocks {
    pub(crate) fn new(text: &str) -> Blocks {
        let mut b = Blocks::default();
        b.chunks = b.pieces(text, false);
        if b.chunks.is_empty() {
            let c = b.chunk(String::new(), String::new(), true);
            b.chunks.push(c);
        }
        b
    }

    fn chunk(&mut self, content: String, sep: String, born: bool) -> Chunk {
        self.next_uid = self.next_uid.wrapping_add(1);
        Chunk { uid: self.next_uid, content, sep, born, height: 0.0, width: 0.0, raw: false }
    }

    fn pieces(&mut self, text: &str, born: bool) -> Vec<Chunk> {
        iure_doc::chunks(text)
            .into_iter()
            .map(|r| {
                let (c, s) = split_ws(text.get(r).unwrap_or(""));
                self.chunk(c, s, born)
            })
            .collect()
    }

    /// El documento.
    pub(crate) fn text(&self) -> String {
        let mut out = String::with_capacity(self.chunks.iter().map(|c| c.content.len() + c.sep.len()).sum());
        for c in &self.chunks {
            if c.born {
                if c.content.is_empty() {
                    continue;
                }
                if !out.is_empty() {
                    while !out.ends_with("\n\n") {
                        out.push('\n');
                    }
                }
            }
            out.push_str(&c.content);
            out.push_str(&c.sep);
        }
        out
    }

    /// El bloque `i` cambió (el cursor quedó en `cursor`, en caracteres): se vuelve a partir por si
    /// ahora son varios. Devuelve dónde queda el cursor.
    pub(crate) fn edited(&mut self, i: usize, cursor: usize) -> Option<Focus> {
        let old = self.chunks.get(i)?;
        let (uid, born, height, width) = (old.uid, old.born, old.height, old.width);
        let text = format!("{}{}", old.content, old.sep);
        let mut pieces = self.pieces(&text, born);
        if pieces.is_empty() {
            // Quedó vacío: se queda el bloque, sin texto.
            let c = self.chunks.get_mut(i)?;
            c.content.clear();
            return Some((uid, 0));
        }
        if let Some(p) = pieces.first_mut() {
            p.uid = uid;
            p.height = height;
            p.width = width;
        }
        // El cursor, contado sobre el texto entero, cae en uno de los trozos. Si cae en el espacio
        // tras un trozo (un salto al final de un bloque: Intro que sale de una lista, p. ej.), ahí
        // empieza un bloque nuevo.
        let mut left = cursor;
        let mut target = None;
        let mut in_sep = None;
        for (k, p) in pieces.iter().enumerate() {
            let n = p.content.chars().count();
            let total = n.saturating_add(p.sep.chars().count());
            if left <= n {
                target = Some((p.uid, left));
                break;
            }
            if left < total {
                in_sep = Some(k);
                break;
            }
            left -= total;
        }
        let target = target.or_else(|| pieces.last().map(|p| (p.uid, p.content.chars().count())));
        self.chunks.splice(i..=i, pieces);
        if let Some(k) = in_sep {
            return self.break_after(i + k);
        }
        target
    }

    /// Intro al final del bloque `i`: uno nuevo y vacío debajo.
    pub(crate) fn break_after(&mut self, i: usize) -> Option<Focus> {
        if i >= self.chunks.len() || self.chunks.len() >= iure_doc::MAX_BLOCKS {
            return None;
        }
        // Al final del documento, un solo salto tras él.
        let sep = if i + 1 >= self.chunks.len() { "\n" } else { "\n\n" };
        let c = self.chunk(String::new(), sep.to_string(), true);
        let uid = c.uid;
        self.chunks.insert(i + 1, c);
        Some((uid, 0))
    }

    /// Un bloque vacío antes del `i` (con su línea en blanco).
    pub(crate) fn break_before(&mut self, i: usize) -> Option<Focus> {
        if i >= self.chunks.len() || self.chunks.len() >= iure_doc::MAX_BLOCKS {
            return None;
        }
        let c = self.chunk(String::new(), "\n\n".to_string(), true);
        let uid = c.uid;
        self.chunks.insert(i, c);
        Some((uid, 0))
    }

    /// Retroceso al inicio del bloque `i`: se une con el anterior.
    pub(crate) fn merge_prev(&mut self, i: usize) -> Option<Focus> {
        let p = i.checked_sub(1)?;
        let cur = self.chunks.get(i)?.clone();
        let prev = self.chunks.get(p)?.clone();
        if cur.born && cur.content.is_empty() {
            self.chunks.remove(i);
            return Some((prev.uid, prev.content.chars().count()));
        }
        if prev.born && prev.content.is_empty() {
            self.chunks.remove(p);
            return Some((cur.uid, 0));
        }
        let mut at = prev.content.chars().count();
        let c = self.chunks.get_mut(p)?;
        // UX-37: al unirse no quedan marcas a la vista (el `## ` del de abajo, dos negritas pegadas).
        let joined = format!("{}\n{}", prev.content, cur.content);
        match crate::marks(&joined).delete(&joined, prev.content.len()) {
            crate::wys::Guard::Edit(t, caret) => {
                at = t.get(..caret).map_or(at, |h| h.chars().count());
                c.content = t;
            }
            _ => c.content.push_str(&cur.content),
        }
        c.sep = cur.sep;
        c.born = prev.born && cur.born;
        self.chunks.remove(i);
        self.edited(p, at)
    }

    /// Supr al final del bloque `i`: se une con el siguiente.
    pub(crate) fn merge_next(&mut self, i: usize) -> Option<Focus> {
        if i + 1 >= self.chunks.len() {
            return None;
        }
        self.merge_prev(i + 1)
    }

    /// Dónde empieza (en caracteres del documento, [`Blocks::text`]) el texto de cada bloque.
    pub(crate) fn starts(&self) -> Vec<usize> {
        fn push(s: &str, n: &mut usize, tail: &mut (Option<char>, Option<char>)) {
            let mut last: Vec<char> = s.chars().rev().take(2).collect();
            last.reverse();
            for ch in last {
                *tail = (tail.1, Some(ch));
            }
            *n = n.saturating_add(s.chars().count());
        }
        let mut out = Vec::with_capacity(self.chunks.len());
        let mut n = 0usize;
        let mut tail = (None, None);
        for c in &self.chunks {
            if c.born {
                if c.content.is_empty() {
                    out.push(n);
                    continue;
                }
                if n > 0 {
                    while tail != (Some('\n'), Some('\n')) {
                        push("\n", &mut n, &mut tail);
                    }
                }
            }
            out.push(n);
            push(&c.content, &mut n, &mut tail);
            push(&c.sep, &mut n, &mut tail);
        }
        out
    }

    /// Caracteres del documento antes del bloque `uid`.
    pub(crate) fn offset_of(&self, uid: u64) -> usize {
        let starts = self.starts();
        self.index_of(uid).and_then(|i| starts.get(i).copied()).unwrap_or(0)
    }

    /// El bloque y la posición de un carácter del documento (en su texto, no en su espacio final).
    pub(crate) fn at_offset(&self, offset: usize) -> Focus {
        let starts = self.starts();
        let mut best: Option<(&Chunk, usize)> = None;
        for (c, &s) in self.chunks.iter().zip(&starts) {
            if s > offset {
                break;
            }
            if !(c.born && c.content.is_empty()) || best.is_none() {
                best = Some((c, s));
            }
        }
        match best {
            Some((c, s)) => (c.uid, (offset - s).min(c.content.chars().count())),
            None => self.chunks.first().map_or((0, 0), |c| (c.uid, 0)),
        }
    }

    fn index_of(&self, uid: u64) -> Option<usize> {
        self.chunks.iter().position(|c| c.uid == uid)
    }
}

/// Alto más grande con que se ve un diagrama o una imagen (una foto vertical no ocupa páginas).
const MAX_IMAGE_HEIGHT: f32 = 640.0;

/// Estado del editor entre cuadros.
#[derive(Clone, Default)]
struct State {
    /// El último dibujo bueno de cada bloque de diagrama (vista previa mientras se edita).
    previews: std::collections::HashMap<u64, (egui::TextureHandle, egui::Vec2)>,
    /// El bloque de diagrama con el menú «Plantilla» abierto.
    templates: Option<u64>,
    blocks: Blocks,
    /// Huella del texto que el editor conoce (si el anfitrión lo cambia, se vuelve a partir).
    hash: u64,
    /// Cursor pendiente de poner (tras partir o unir bloques).
    focus: Option<Focus>,
    /// Deshacer y rehacer de todo el documento.
    history: crate::history::History,
    /// ¿Algún bloque tenía el foco el cuadro anterior? (Entonces Ctrl+Z es del editor.)
    active: bool,
    /// Selección que cruza bloques: (ancla, cabeza) en caracteres del documento.
    span: Option<(usize, usize)>,
    /// Cursor del bloque con el foco (bloque, posición) cuando no había botón pulsado: de ahí
    /// parte Mayús+clic en otro bloque.
    caret: Option<Focus>,
    /// El otro extremo de la selección del bloque con el foco (para la barra de formato).
    anchor: Option<Focus>,
    /// Celda activa de una tabla (bloque, fila, columna): su barra se ve.
    cell: Option<(u64, usize, usize)>,
    /// Celda que toma el foco cuando se dibuje.
    cell_focus: Option<(u64, usize, usize)>,
    /// Lo que se selecciona en esa celda (caracteres); si no, el cursor va al final.
    cell_select: Option<(usize, usize)>,
    /// La última celda con el foco, mientras ningún bloque lo tome después: la barra de formato, al
    /// pulsarla, ya se llevó el foco.
    last_cell: Option<(u64, usize, usize)>,
    /// Dónde se dibujó el documento: un clic fuera (la barra, un panel) no quita la selección.
    rect: Option<egui::Rect>,
    /// Diagramas dibujados (texturas), compartida con los hilos que dibujan.
    diagrams: crate::diagrams::Cache,
    /// Buscar y reemplazar.
    find: FindState,
    /// Selección pendiente de poner en un bloque (bloque, desde, hasta), al cerrar la búsqueda.
    select: Option<(u64, usize, usize)>,
    /// Markdown que se pegará cuando un bloque tenga el foco (imágenes soltadas sin foco).
    pending_paste: Option<String>,
    /// Aviso breve (texto, hasta cuándo), p. ej. por qué no se pudo pegar una imagen.
    notice: Option<(String, f64)>,
}

/// Estado de buscar y reemplazar (Ctrl+F, Ctrl+H).
#[derive(Clone, Default)]
struct FindState {
    open: bool,
    replace: bool,
    query: String,
    with: String,
    case: bool,
    current: usize,
    /// El campo de búsqueda toma el foco este cuadro.
    focus_query: bool,
    /// Desplazar hasta la coincidencia actual.
    scroll: bool,
    /// Coincidencias (caracteres del documento) y la huella de (texto, búsqueda, mayúsculas).
    matches: Vec<std::ops::Range<usize>>,
    key: u64,
    /// Dónde estaba el cursor al abrir: la coincidencia actual es la primera desde ahí.
    anchor: Option<usize>,
}

fn hash_str(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Alto estimado de un bloque que aún no se dibuja.
fn estimate(content: &str, row_h: f32, width: f32, size: f32) -> f32 {
    let per_row = (width / (size * 0.55)).max(10.0) as usize;
    let rows: usize = content.split('\n').take(10_000).map(|l| l.chars().count() / per_row.max(1) + 1).sum();
    let scale = if content.starts_with('#') { 1.6 } else { 1.0 };
    rows as f32 * row_h * scale
}

/// ¿Intro al final de `content` cierra el bloque? (No dentro de una cerca de código abierta.)
fn closes(content: &str) -> bool {
    !content.trim().is_empty() && iure_doc::chunks(&format!("{content}\n\nx")).len() >= 2
}

/// Lo que pide una tecla entre bloques.
enum Act {
    Edited(usize, usize),
    Break(usize),
    /// Un bloque vacío antes del `i` (para escribir antes de un dibujo).
    BreakBefore(usize),
    MergePrev(usize),
    MergeNext(usize),
    Focus(Focus),
    /// Selección entre bloques: de (bloque, posición) a (bloque, posición); `caret` pone el
    /// cursor en la cabeza (con teclado; arrastrando no).
    Span {
        from: (usize, usize),
        to: (usize, usize),
        caret: bool,
    },
    /// Una tabla cambió desde su cuadrícula (el foco sigue en la celda).
    Table(usize),
    /// Tres Intro al final de un bloque de código: el bloque cerrado y uno nuevo debajo.
    CodeExit(usize, String),
}

/// La tecla entre bloques que toca en el bloque `i` (antes de que la vea su campo).
fn block_key(ui: &Ui, fid: Id, blocks: &Blocks, i: usize) -> Option<Act> {
    // Con el menú de `/` o `[[` abierto, las flechas e Intro son suyas.
    if crate::suggest::is_open(ui, fid) {
        return None;
    }
    let c = blocks.chunks.get(i)?;
    let range = TextEditState::load(ui.ctx(), fid)?.cursor.char_range()?;
    let p = range.primary.index.0;
    let len = c.content.chars().count();
    let row = cached_galley(ui, fid).map(|g| {
        let r = g.layout_from_cursor(CCursor::new(p)).row;
        (r == 0, r + 1 >= g.rows.len())
    });
    let (first_row, last_row) = row.unwrap_or((true, true));
    // UX-37: con marcas ocultas al principio o al final del bloque (`**`, `## `), el cursor junto
    // a ellas ya está, en pantalla, en el borde. Un título se queda con su Retroceso (lo vuelve
    // párrafo antes de unirse al de arriba).
    let (at_start, heading_lead, at_end) = if p == 0 || p == len {
        (p == 0, false, p == len)
    } else {
        let m = crate::wys_ui::marks_of(ui, fid, &c.content);
        let pb = c.content.char_indices().nth(p).map_or(c.content.len(), |(b, _)| b);
        let start = m.at_start(pb);
        (start.is_some(), start == Some(true), m.at_end(&c.content, pb))
    };
    let prev = i.checked_sub(1).and_then(|j| blocks.chunks.get(j));
    let next = blocks.chunks.get(i + 1);
    // Re Pág / Av Pág: una pantalla arriba o abajo; dentro del bloque si es largo, y si no, al
    // bloque que quede ahí (por la altura de cada uno).
    let dir = ui.input_mut(|x| {
        if x.consume_key(egui::Modifiers::NONE, Key::PageDown) {
            1.0
        } else if x.consume_key(egui::Modifiers::NONE, Key::PageUp) {
            -1.0
        } else {
            0.0
        }
    });
    if dir != 0.0 {
        let page = (ui.clip_rect().height() * 0.9).max(80.0);
        // Regresión (dueño 2026-11-23): el cursor cambiaba de página pero la vista no; ahora el
        // documento se desplaza una pantalla con él.
        ui.scroll_with_delta(egui::vec2(0.0, -dir * page));
        let g = cached_galley(ui, fid);
        let (caret, block_h) = g
            .as_ref()
            .map_or((0.0, c.height), |g| (g.pos_from_cursor(CCursor::new(p)).center().y, g.rect.height().max(1.0)));
        let target = caret + dir * page;
        if let Some(g) = &g
            && (0.0..=block_h).contains(&target)
        {
            let x = g.pos_from_cursor(CCursor::new(p)).center().x;
            let to = g.cursor_from_pos(egui::vec2(x, target)).index.0;
            return Some(Act::Focus((c.uid, to)));
        }
        // Fuera del bloque: lo que falta, en los bloques de abajo (o de arriba).
        let mut rest = if dir > 0.0 { target - block_h } else { -target };
        let order: Vec<usize> = if dir > 0.0 { (i + 1..blocks.chunks.len()).collect() } else { (0..i).rev().collect() };
        let mut land = None;
        for j in order {
            let Some(ch) = blocks.chunks.get(j) else { break };
            land = Some(ch);
            if rest <= ch.height.max(1.0) {
                break;
            }
            rest -= ch.height.max(1.0);
        }
        return match land {
            Some(ch) => Some(Act::Focus((ch.uid, 0))),
            // Ya en el primero o el último: al principio o al final del bloque.
            None => Some(Act::Focus((c.uid, if dir > 0.0 { len } else { 0 }))),
        };
    }
    // Mayús+flecha en el borde del bloque: la selección sigue en el bloque de al lado.
    let shift_only = ui.input(|x| x.modifiers.shift && !x.modifiers.command && !x.modifiers.alt && !x.modifiers.ctrl);
    if shift_only {
        let anchor = (i, range.secondary.index.0);
        return ui.input_mut(|inp| {
            let mut take = |k: Key| inp.consume_key(egui::Modifiers::SHIFT, k);
            if next.is_some() && ((last_row && take(Key::ArrowDown)) || (p == len && take(Key::ArrowRight))) {
                return Some(Act::Span { from: anchor, to: (i + 1, 0), caret: true });
            }
            if let Some(pr) = prev
                && ((first_row && take(Key::ArrowUp)) || (p == 0 && take(Key::ArrowLeft)))
            {
                return Some(Act::Span { from: anchor, to: (i - 1, pr.content.chars().count()), caret: true });
            }
            None
        });
    }
    if range.primary.index != range.secondary.index {
        return None;
    }
    ui.input_mut(|inp| {
        if !inp.modifiers.is_none() {
            return None;
        }
        let mut take = |k: Key| inp.consume_key(egui::Modifiers::NONE, k);
        if let Some(e) = edit::code_exit(&c.content, p)
            && take(Key::Enter)
        {
            return Some(Act::CodeExit(i, e.text));
        }
        if at_end && edit::on_enter(&c.content, len).is_none() && closes(&c.content) && take(Key::Enter) {
            return Some(Act::Break(i));
        }
        if at_start && !heading_lead && prev.is_some() && take(Key::Backspace) {
            return Some(Act::MergePrev(i));
        }
        if at_end && next.is_some() && take(Key::Delete) {
            return Some(Act::MergeNext(i));
        }
        if let Some(pr) = prev
            && ((first_row && take(Key::ArrowUp)) || (at_start && take(Key::ArrowLeft)))
        {
            return Some(Act::Focus((pr.uid, pr.content.chars().count())));
        }
        if let Some(nx) = next
            && ((last_row && take(Key::ArrowDown)) || (at_end && take(Key::ArrowRight)))
        {
            return Some(Act::Focus((nx.uid, 0)));
        }
        None
    })
}

/// Lo que pidió la barra de un dibujo.
enum OverlayAct {
    /// Una acción de los mapas mentales ([`crate::DiagramRenderer::node_action`]).
    Node(usize, crate::NodeAction),
    /// El bloque ya cambiado (S1.33: acción con su dato o un arrastre) y dónde dejar el cursor.
    Block(String, Option<usize>),
}

/// Estado de la barra de un dibujo (entre cuadros).
#[derive(Clone, Default)]
struct Overlay {
    /// Lo elegido: una zona o un hueco.
    sel: Option<crate::Target>,
    /// Una acción esperando su texto (el globo) y lo escrito.
    asking: Option<(crate::Target, crate::ActionDef)>,
    /// La opción ya elegida de una acción que pide opción y texto.
    choice: Option<usize>,
    text: String,
    focus_text: bool,
    /// Una acción esperando que se pulse otra zona.
    picking: Option<(crate::Target, crate::ActionDef)>,
    /// La zona que se arrastra.
    drag: Option<usize>,
    /// Tamaño de la barra en el cuadro anterior (para colocarla sin tapar otras zonas).
    bar_size: Option<egui::Vec2>,
    /// Intro sobre una zona enfocada: el foco pasa al primer botón de su barra.
    focus_bar: bool,
}

/// Dónde va la barra de `sel` (en pantalla): el primer lugar —debajo, arriba, a la derecha, a la
/// izquierda— donde no tapa otra zona y cabe en `room`; si ninguno, debajo.
fn bar_place(sel: egui::Rect, size: egui::Vec2, others: &[egui::Rect], room: egui::Rect) -> egui::Pos2 {
    const GAP: f32 = 6.0;
    let below = egui::pos2(sel.left(), sel.bottom() + GAP);
    let candidates = [
        below,
        egui::pos2(sel.left(), sel.top() - GAP - size.y),
        egui::pos2(sel.right() + GAP, sel.center().y - size.y / 2.0),
        egui::pos2(sel.left() - GAP - size.x, sel.center().y - size.y / 2.0),
    ];
    let free = |p: &egui::Pos2| {
        let r = egui::Rect::from_min_size(*p, size);
        !others.iter().any(|o| o.intersects(r))
    };
    let fits = |p: &egui::Pos2| room.contains_rect(egui::Rect::from_min_size(*p, size));
    candidates
        .iter()
        .find(|p| free(p) && fits(p))
        .or_else(|| candidates.iter().find(|p| free(p)))
        .copied()
        .unwrap_or(below)
}

/// La barra de las zonas de un dibujo: elegir una zona (un clic) o un hueco y sus acciones; el
/// globo del texto, elegir otra zona y arrastrar. Devuelve si el clic fue para la barra (no para
/// editar el código) y lo pedido.
fn node_overlay(
    ui: &Ui,
    key: Id,
    resp: &egui::Response,
    size: egui::Vec2,
    spots: &[crate::Hotspot],
    r: &dyn crate::DiagramRenderer,
    content: &str,
) -> (bool, Option<OverlayAct>) {
    use crate::{ActionData, ActionInput, NodeAction, Target};
    use iurefficient_ui::icons::{Icon, icon_button};
    let pick = iurefficient_ui::lang::pick;
    let img = resp.rect;
    let k = img.width() / size.x.max(1.0);
    let screen = |r: [f32; 4]| {
        egui::Rect::from_min_max(img.min + egui::vec2(r[0] * k, r[1] * k), img.min + egui::vec2(r[2] * k, r[3] * k))
    };
    let local = |p: egui::Pos2| [(p.x - img.min.x) / k.max(f32::EPSILON), (p.y - img.min.y) / k.max(f32::EPSILON)];
    let at = |p: egui::Pos2| spots.iter().find(|s| screen(s.rect).expand(2.0).contains(p));
    let mut st = ui.data(|d| d.get_temp::<Overlay>(key)).unwrap_or_default();
    let mut act: Option<OverlayAct> = None;
    let mut hit = false;
    let do_apply = |t: Target, a: &crate::ActionDef, data: ActionData| {
        r.apply(content, t, a.id, data).map(|(b, c)| OverlayAct::Block(b, c))
    };
    // Cursor: mano sobre una zona; «mover» sobre una arrastrable.
    if let Some(p) = resp.hover_pos() {
        match at(p) {
            Some(s) if s.draggable => ui.ctx().set_cursor_icon(egui::CursorIcon::Grab),
            Some(_) => ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand),
            None if st.picking.is_some() => ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed),
            None => {}
        }
    }
    // Arrastrar una zona: un fantasma bajo el puntero; al soltar, la app cambia el bloque.
    // Se busca la zona donde empezó a apretarse (al notarse el arrastre, el puntero ya se movió).
    if resp.drag_started()
        && let Some(s) = ui.input(|i| i.pointer.press_origin()).and_then(at).filter(|s| s.draggable)
    {
        st.drag = Some(s.id);
        st.sel = Some(Target::Spot(s.id));
        hit = true;
    }
    if let Some(id) = st.drag {
        hit = true;
        if let Some(p) = ui.ctx().pointer_latest_pos() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            let accent = ui.visuals().selection.stroke.color;
            ui.painter().circle(p, 6.0, accent.gamma_multiply(0.5), egui::Stroke::new(1.5, accent));
            // La guía: dónde quedaría (coordenadas, fecha…), junto al puntero.
            if img.contains(p)
                && let Some(hint) = r.drag_hint(content, id, local(p))
            {
                let font = egui::TextStyle::Small.resolve(ui.style());
                let galley = ui.painter().layout_no_wrap(hint, font, ui.visuals().text_color());
                let at = p + egui::vec2(12.0, -galley.size().y - 8.0);
                let bg = egui::Rect::from_min_size(at, galley.size()).expand(4.0);
                ui.painter().rect(
                    bg,
                    4.0,
                    ui.visuals().window_fill,
                    ui.visuals().window_stroke,
                    egui::StrokeKind::Outside,
                );
                ui.painter().galley(at, galley, ui.visuals().text_color());
            }
            if resp.drag_stopped() {
                st.drag = None;
                if img.contains(p) {
                    act = r.drag(content, id, local(p)).map(|b| OverlayAct::Block(b, None));
                }
            }
        }
        if !ui.input(|i| i.pointer.any_down()) {
            st.drag = None;
        }
    }
    if resp.clicked() || resp.double_clicked() {
        let p = resp.interact_pointer_pos();
        let spot = p.and_then(at).map(|s| s.id);
        if let Some((t, a)) = st.picking.take() {
            // Elegir la otra zona («Conectar con…»): un clic en un hueco cancela.
            hit = true;
            if let Some(id) = spot {
                act = do_apply(t, &a, ActionData::Spot(id));
            }
        } else if let Some(id) = spot {
            hit = true;
            st.sel = Some(Target::Spot(id));
            st.asking = None;
            if resp.double_clicked() {
                act = Some(OverlayAct::Node(id, NodeAction::Goto));
            }
        } else if let Some(p) = p
            && !resp.double_clicked()
            && !r.canvas_actions(content, local(p)).is_empty()
        {
            hit = true;
            st.sel = Some(Target::Canvas(local(p)));
            st.asking = None;
        } else {
            st.sel = None;
        }
    }
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        st = Overlay::default();
    }
    // Teclado y lector de pantalla: cada zona es un elemento enfocable (Tab) con su nombre; al
    // enfocarla se elige (y aparece su barra); Intro pasa a los botones de la barra.
    let pick_lang = iurefficient_ui::lang::pick;
    for (n, s) in spots.iter().enumerate().take(500) {
        let z = ui.interact(screen(s.rect), key.with(("zona", s.id)), egui::Sense::focusable_noninteractive());
        let name =
            r.spot_label(content, s.id).unwrap_or_else(|| format!("{} {}", pick_lang("Element", "Elemento"), n + 1));
        z.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if z.has_focus() {
            if st.picking.is_none() && st.sel != Some(Target::Spot(s.id)) {
                st.sel = Some(Target::Spot(s.id));
                st.asking = None;
            }
            if let Some((t, a)) = st.picking.clone()
                && ui.input(|i| i.key_pressed(Key::Enter))
            {
                // «Conectar con…» con el teclado: Intro sobre la otra zona.
                st.picking = None;
                act = do_apply(t, &a, ActionData::Spot(s.id));
            } else if ui.input(|i| i.key_pressed(Key::Enter)) {
                st.focus_bar = true;
            }
            ui.painter().rect_stroke(
                screen(s.rect).expand(5.0),
                6.0,
                egui::Stroke::new(1.0, ui.visuals().selection.stroke.color.gamma_multiply(0.6)),
                egui::StrokeKind::Outside,
            );
        }
    }
    // Lo elegido, marcado.
    let accent = ui.visuals().selection.stroke.color;
    let marked = match st.sel {
        Some(Target::Spot(id)) => spots.iter().find(|s| s.id == id).map(|s| {
            let r = screen(s.rect).expand(3.0);
            ui.painter().rect_stroke(r, 6.0, egui::Stroke::new(2.0, accent), egui::StrokeKind::Outside);
            (r, Some(id))
        }),
        Some(Target::Canvas([x, y])) => {
            let p = img.min + egui::vec2(x * k, y * k);
            ui.painter().circle_stroke(p, 5.0, egui::Stroke::new(2.0, accent));
            Some((egui::Rect::from_center_size(p, egui::vec2(10.0, 10.0)), None))
        }
        None => None,
    };
    // La barra no tapa las otras zonas (los nodos vecinos) si hay un lugar libre.
    let anchor = marked.map(|(r, id)| {
        let others: Vec<egui::Rect> =
            spots.iter().filter(|s| Some(s.id) != id).map(|s| screen(s.rect).expand(2.0)).collect();
        let size = st.bar_size.unwrap_or(egui::vec2(140.0, 28.0));
        bar_place(r, size, &others, ui.clip_rect()) - egui::vec2(0.0, 6.0)
    });
    if let (Some(t), Some(pos)) = (st.sel, anchor) {
        let defs = match t {
            Target::Spot(id) => r.spot_actions(content, id),
            Target::Canvas(p) => r.canvas_actions(content, p),
        };
        let shown = egui::Area::new(key.with("bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos + egui::vec2(0.0, 6.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).inner_margin(egui::Margin::symmetric(4, 2)).show(ui, |ui| {
                    if let Some((_, a)) = &st.picking {
                        if let ActionInput::OtherSpot(prompt) = &a.input {
                            ui.label(prompt.as_str());
                        }
                        return;
                    }
                    if let Some((at_t, a)) = st.asking.clone() {
                        // El globo del texto.
                        if let ActionInput::Text { prompt, .. } | ActionInput::ChoiceText { prompt, .. } = &a.input {
                            ui.label(prompt.as_str());
                        }
                        ui.horizontal(|ui| {
                            let te = ui.add(egui::TextEdit::singleline(&mut st.text).desired_width(220.0));
                            if std::mem::take(&mut st.focus_text) {
                                te.request_focus();
                            }
                            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                            if ui.button(pick("OK", "Aceptar")).clicked() || enter {
                                let text = std::mem::take(&mut st.text);
                                let data = match st.choice.take() {
                                    Some(c) => ActionData::ChoiceText(c, text),
                                    None => ActionData::Text(text),
                                };
                                act = do_apply(at_t, &a, data);
                                st.asking = None;
                            }
                        });
                        return;
                    }
                    ui.horizontal(|ui| {
                        if defs.is_empty() {
                            // Los mapas mentales (la barra de siempre).
                            let Target::Spot(id) = t else { return };
                            let child =
                                icon_button(ui, Icon::Indent, pick("Add child branch", "Añadir rama hija"), true);
                            if std::mem::take(&mut st.focus_bar) {
                                child.request_focus();
                            }
                            if child.clicked() {
                                act = Some(OverlayAct::Node(id, NodeAction::AddChild));
                            }
                            if icon_button(ui, Icon::Plus, pick("Add sibling branch", "Añadir rama hermana"), true)
                                .clicked()
                            {
                                act = Some(OverlayAct::Node(id, NodeAction::AddSibling));
                            }
                            if icon_button(ui, Icon::Trash, pick("Delete branch", "Eliminar rama"), true).clicked() {
                                act = Some(OverlayAct::Node(id, NodeAction::Delete));
                            }
                            return;
                        }
                        for (k, a) in defs.iter().enumerate() {
                            let b = icon_button(ui, a.icon, &a.label, true);
                            if k == 0 && std::mem::take(&mut st.focus_bar) {
                                b.request_focus();
                            }
                            match &a.input {
                                ActionInput::None => {
                                    if b.clicked() {
                                        act = do_apply(t, a, ActionData::None);
                                    }
                                }
                                ActionInput::Text { initial, .. } => {
                                    if b.clicked() {
                                        st.text = initial.clone();
                                        st.choice = None;
                                        st.focus_text = true;
                                        st.asking = Some((t, a.clone()));
                                    }
                                }
                                ActionInput::OtherSpot(_) => {
                                    if b.clicked() {
                                        st.picking = Some((t, a.clone()));
                                    }
                                }
                                ActionInput::ChoiceText { options, .. } => {
                                    egui::Popup::menu(&b).show(|ui| {
                                        for (n, o) in options.iter().enumerate() {
                                            if ui.button(o.as_str()).clicked() {
                                                st.text.clear();
                                                st.choice = Some(n);
                                                st.focus_text = true;
                                                st.asking = Some((t, a.clone()));
                                                ui.close();
                                            }
                                        }
                                    });
                                }
                                ActionInput::Choice(opts) => {
                                    egui::Popup::menu(&b).show(|ui| {
                                        for (n, o) in opts.iter().enumerate() {
                                            if ui.button(o.as_str()).clicked() {
                                                act = do_apply(t, a, ActionData::Choice(n));
                                                ui.close();
                                            }
                                        }
                                    });
                                }
                            }
                        }
                    });
                });
            });
        let size = shown.response.rect.size();
        if st.bar_size != Some(size) {
            st.bar_size = Some(size);
            ui.ctx().request_repaint();
        }
    }
    // Hecha una acción, la barra se cierra (la zona puede haber cambiado de número).
    if matches!(act, Some(OverlayAct::Block(..))) {
        st = Overlay::default();
    }
    ui.data_mut(|d| d.insert_temp(key, st));
    (hit, act)
}

/// La franja de alto `h` (al menos 14 puntos) junto a un dibujo o una tabla: al pasar se marca y un
/// clic abre ahí un párrafo nuevo (como el «cursor entre bloques» de IureEditor 1.x). Devuelve si
/// se pulsó y el alto que ocupó.
fn gap_zone(ui: &mut Ui, h: f32) -> (bool, f32) {
    let h = h.max(14.0);
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
    let label = iurefficient_ui::lang::pick("Click to write here", "Clic para escribir aquí");
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        let c = ui.visuals().selection.stroke.color;
        ui.painter().line_segment(
            [egui::pos2(rect.left(), rect.center().y), egui::pos2(rect.right(), rect.center().y)],
            egui::Stroke::new(1.0, c.gamma_multiply(0.5)),
        );
        let font = egui::FontId::proportional(11.0);
        let g = ui.painter().layout_no_wrap(label.to_string(), font, c);
        let r = egui::Rect::from_min_size(egui::pos2(rect.left() + 8.0, rect.center().y - g.size().y / 2.0), g.size())
            .expand(2.0);
        ui.painter().rect_filled(r, 3.0, ui.visuals().panel_fill);
        ui.painter().galley(r.min + egui::vec2(2.0, 2.0), g, c);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    (resp.clicked(), h)
}

/// El dibujo de un diagrama junto a su texto, a lo más `max_w` de ancho.
fn side_image(ui: &mut Ui, tex: &egui::TextureHandle, size: egui::Vec2, max_w: f32) -> egui::Response {
    let k = (max_w / size.x.max(1.0)).min(MAX_IMAGE_HEIGHT / size.y.max(1.0)).min(1.0);
    let r = ui
        .add(egui::Image::new((tex.id(), size * k)).sense(egui::Sense::click()))
        .on_hover_text(iurefficient_ui::lang::pick("Right-click: options", "Clic derecho: opciones"));
    r.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Image,
            true,
            iurefficient_ui::lang::pick("Diagram drawing", "Dibujo del diagrama"),
        )
    });
    r
}

/// La tabla de un bloque, si lo es (y `pulldown-cmark` también la lee como tabla).
fn table_of(content: &str) -> Option<Grid> {
    use pulldown_cmark::{Event, Options, Parser, Tag};
    if !content.contains('|') {
        return None;
    }
    let g = Grid::parse(content)?;
    let first = Parser::new_ext(content, Options::ENABLE_TABLES).next();
    matches!(first, Some(Event::Start(Tag::Table(_)))).then_some(g)
}

/// Lo que pide la entrada con una selección entre bloques.
enum SpanOp {
    Copy,
    Cut,
    /// Cambiar lo seleccionado por este texto (teclear, pegar, borrar).
    Put(String),
    Move(span::Move),
    /// Quitar la selección y dejar el cursor aquí.
    End(usize),
    All,
    Clear,
}

/// Toma (antes que los campos) las teclas y el portapapeles que actúan sobre la selección.
/// `inside`: el botón se pulsó sobre el documento.
fn span_input(ui: &Ui, a: usize, head: usize, inside: bool) -> Option<SpanOp> {
    use egui::Event;
    use span::Move;
    ui.input_mut(|i| {
        if inside && !i.modifiers.shift {
            return Some(SpanOp::Clear);
        }
        let mut op = None;
        let events = std::mem::take(&mut i.events);
        let mut keep = Vec::with_capacity(events.len());
        for e in events {
            if op.is_some() {
                keep.push(e);
                continue;
            }
            let got = match &e {
                Event::Copy => Some(SpanOp::Copy),
                Event::Cut => Some(SpanOp::Cut),
                Event::Paste(t) | Event::Text(t) => Some(SpanOp::Put(t.clone())),
                Event::Key { key, pressed: true, modifiers: m, .. } => match key {
                    Key::Backspace | Key::Delete => Some(SpanOp::Put(String::new())),
                    Key::Enter if !m.command => Some(SpanOp::Put("\n".into())),
                    Key::Escape => Some(SpanOp::End(head)),
                    Key::A if m.command => Some(SpanOp::All),
                    Key::ArrowLeft if m.shift => Some(SpanOp::Move(Move::Left)),
                    Key::ArrowRight if m.shift => Some(SpanOp::Move(Move::Right)),
                    Key::ArrowUp if m.shift => Some(SpanOp::Move(Move::Up)),
                    Key::ArrowDown if m.shift => Some(SpanOp::Move(Move::Down)),
                    Key::Home if m.shift => {
                        Some(SpanOp::Move(if m.command { Move::DocStart } else { Move::LineStart }))
                    }
                    Key::End if m.shift => Some(SpanOp::Move(if m.command { Move::DocEnd } else { Move::LineEnd })),
                    Key::ArrowLeft | Key::ArrowUp | Key::Home => Some(SpanOp::End(a.min(head))),
                    Key::ArrowRight | Key::ArrowDown | Key::End => Some(SpanOp::End(a.max(head))),
                    _ => None,
                },
                _ => None,
            };
            match got {
                Some(g) => op = Some(g),
                None => keep.push(e),
            }
        }
        i.events = keep;
        op
    })
}

/// Pinta la selección sobre las posiciones `a..b` (caracteres del bloque) de un bloque dibujado
/// en `pos`; `past`: la selección sigue después del bloque (se pinta hasta el final de la fila).
fn paint_span(ui: &Ui, galley: &egui::Galley, pos: egui::Pos2, a: usize, b: usize, past: bool) {
    paint_range(ui, galley, pos, a, b, past, ui.visuals().selection.bg_fill.gamma_multiply(0.6));
}

/// Coincidencias de la búsqueda: todas en ámbar suave, la actual más fuerte.
const FIND_ALL: egui::Color32 = egui::Color32::from_rgba_premultiplied(90, 70, 0, 90);
const FIND_CURRENT: egui::Color32 = egui::Color32::from_rgba_premultiplied(160, 90, 0, 150);

/// Un bloque dibujado como imagen o cuadrícula (diagrama, tabla) con coincidencias de la búsqueda:
/// se tiñe entero (más fuerte si tiene la actual) y, si es el destino, se desplaza hasta él.
fn find_tint(
    ui: &Ui,
    st: &mut State,
    starts: Option<&Vec<usize>>,
    i: usize,
    len: usize,
    rect: egui::Rect,
    target: bool,
) {
    let Some(s0) = starts.and_then(|s| s.get(i).copied()) else { return };
    if !st.find.open {
        return;
    }
    let ms = &st.find.matches;
    let k0 = ms.partition_point(|r| r.end <= s0);
    let hit: Vec<usize> =
        ms.iter().enumerate().skip(k0).take_while(|(_, r)| r.start <= s0 + len).map(|(k, _)| k).collect();
    if hit.is_empty() {
        return;
    }
    let color = if hit.contains(&st.find.current) { FIND_CURRENT } else { FIND_ALL };
    ui.painter().rect_filled(rect, 2.0, color.gamma_multiply(0.6));
    if target {
        ui.scroll_to_rect(rect, Some(egui::Align::Center));
        st.find.scroll = false;
    }
}

/// Pinta `a..b` (caracteres del bloque) con `color`; `past`: sigue hasta el final de la fila.
fn paint_range(ui: &Ui, galley: &egui::Galley, pos: egui::Pos2, a: usize, b: usize, past: bool, color: egui::Color32) {
    let rows = galley.rows.len();
    let mut r0 = 0usize;
    for (k, row) in galley.rows.iter().enumerate() {
        let n = row.char_count_excluding_newline().0;
        let all = row.char_count_including_newline().0;
        let last = k + 1 == rows;
        if a <= r0 + n && b >= r0 {
            let (s, e) = (a.max(r0), b.min(r0 + n));
            let to_end = b > r0 + n || (past && last);
            if s < e || to_end {
                let x0 = row.x_offset(egui::text::CharIndex(s - r0));
                let x1 = if to_end { row.size.x + 6.0 } else { row.x_offset(egui::text::CharIndex(e - r0)) };
                let min = pos + row.pos.to_vec2() + egui::vec2(x0, 0.0);
                let max = pos + row.pos.to_vec2() + egui::vec2(x1, row.size.y);
                ui.painter().rect_filled(egui::Rect::from_min_max(min, max), 0.0, color);
            }
        }
        r0 += all;
    }
}

/// El bloque con el foco y si su cursor está al principio / al final de su línea.
fn cursor_line_edges(ui: &Ui, id: Id, st: &State) -> (Option<usize>, bool, bool) {
    let Some((i, c)) =
        st.blocks.chunks.iter().enumerate().find(|(_, c)| ui.memory(|m| m.has_focus(id.with(("block", c.uid)))))
    else {
        return (None, true, true);
    };
    let fid = id.with(("block", c.uid));
    let edges = TextEditState::load(ui.ctx(), fid).and_then(|s| s.cursor.char_range()).map(|r| {
        let (a, b) = (r.primary.index.0.min(r.secondary.index.0), r.primary.index.0.max(r.secondary.index.0));
        let chars: Vec<char> = c.content.chars().collect();
        let start = a == 0 || chars.get(a - 1) == Some(&'\n');
        let end = chars.get(b).is_none_or(|x| *x == '\n');
        (start, end)
    });
    let (start, end) = edges.unwrap_or((true, true));
    (Some(i), start, end)
}

/// Lo seleccionado ahora (en un bloque o entre bloques) y dónde empieza (carácter del
/// documento), para buscarlo.
fn selected_text(ui: &Ui, id: Id, st: &State, text: &str) -> Option<(String, usize)> {
    if let Some((a, b)) = st.span {
        return Some((span::slice(text, a, b), a.min(b)));
    }
    st.blocks.chunks.iter().find_map(|c| {
        let fid = id.with(("block", c.uid));
        if !ui.memory(|m| m.has_focus(fid)) {
            return None;
        }
        let r = TextEditState::load(ui.ctx(), fid)?.cursor.char_range()?;
        let (a, b) = (r.primary.index.0.min(r.secondary.index.0), r.primary.index.0.max(r.secondary.index.0));
        (b > a).then(|| (c.content.chars().skip(a).take(b - a).collect(), st.blocks.offset_of(c.uid).saturating_add(a)))
    })
}

/// La barra de buscar y reemplazar. Cambia `text` al reemplazar.
fn find_bar(ui: &mut Ui, id: Id, st: &mut State, text: &mut String, now: f64, changed: &mut bool) {
    let pick = iurefficient_ui::lang::pick;
    // Las coincidencias, al día con el texto y la búsqueda.
    let key = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        st.find.query.hash(&mut h);
        st.find.case.hash(&mut h);
        h.finish()
    };
    if key != st.find.key {
        st.find.matches = crate::find::find_all(text, &crate::find::unescape(&st.find.query), st.find.case);
        st.find.key = key;
        if let Some(a) = st.find.anchor {
            st.find.current = crate::find::first_from(&st.find.matches, a);
        }
        if st.find.current >= st.find.matches.len() {
            st.find.current = 0;
        }
    }
    let n = st.find.matches.len();
    let (mut go, mut close, mut one, mut all) = (0isize, false, false, false);
    // Una franja bajo la barra de la app, como la 1.x: buscar, contador, anterior/siguiente,
    // mayúsculas, «Reemplazar…» y cerrar; el reemplazo en la misma franja.
    let c = iurefficient_ui::theme::colors(ui);
    let strip = egui::Frame::new()
        .fill(c.surface_alt)
        .corner_radius(6.0)
        .stroke(egui::Stroke::new(1.0, c.separator))
        .inner_margin(egui::Margin::symmetric(10, 6));
    strip.show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let field_frame = |ui: &mut Ui, te: egui::TextEdit<'_>| {
                ui.add(te.desired_width(210.0).margin(egui::Margin::symmetric(8, 4)).background_color(c.surface))
            };
            let tip = pick(
                "Use \\n for a line break, \\t for a tab and \\\\ for a backslash",
                "Usa \\n para salto de línea, \\t para tabulador y \\\\ para barra invertida",
            );
            let q = field_frame(
                ui,
                egui::TextEdit::singleline(&mut st.find.query)
                    .id(id.with("find-query"))
                    .hint_text(pick("Find…", "Buscar…")),
            )
            .on_hover_text(tip);
            q.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SearchInput, true, pick("Find", "Buscar")));
            if st.find.focus_query {
                q.request_focus();
                st.find.focus_query = false;
            }
            if q.changed() {
                st.find.scroll = true;
            }
            if q.lost_focus() {
                let (enter, shift, esc) =
                    ui.input(|i| (i.key_pressed(Key::Enter), i.modifiers.shift, i.key_pressed(Key::Escape)));
                if enter {
                    go = if shift { -1 } else { 1 };
                    q.request_focus();
                } else if esc {
                    close = true;
                }
            }
            let (count, ink) = if st.find.query.is_empty() {
                (String::new(), c.text_muted)
            } else if n == 0 {
                (pick("No matches", "Sin coincidencias").to_string(), c.warning)
            } else {
                (format!("{}/{n}", st.find.current + 1), c.text_muted)
            };
            ui.add_sized(
                egui::vec2(if n == 0 && !st.find.query.is_empty() { 110.0 } else { 52.0 }, 20.0),
                egui::Label::new(egui::RichText::new(count).small().color(ink)),
            );
            let has = n > 0;
            if icons::icon_button(ui, Icon::ChevronUp, pick("Previous (Shift+Enter)", "Anterior (Mayús+Intro)"), has)
                .clicked()
            {
                go = -1;
            }
            if icons::icon_button(ui, Icon::ChevronDown, pick("Next (Enter)", "Siguiente (Intro)"), has).clicked() {
                go = 1;
            }
            let mut case = st.find.case;
            let aa = egui::RichText::new("Aa").color(if case { c.accent } else { c.text });
            if ui
                .add(egui::Button::selectable(case, aa).corner_radius(4.0))
                .on_hover_text(pick("Match case", "Distinguir mayúsculas"))
                .clicked()
            {
                case = !case;
                st.find.case = case;
            }
            if ui.add(egui::Button::new(pick("Replace…", "Reemplazar…")).frame(false)).clicked() {
                st.find.replace = !st.find.replace;
            }
            if st.find.replace {
                let w = field_frame(
                    ui,
                    egui::TextEdit::singleline(&mut st.find.with)
                        .id(id.with("find-with"))
                        .hint_text(pick("Replace with…", "Reemplazar con…")),
                )
                .on_hover_text(tip);
                w.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::TextInput, true, pick("Replace with", "Reemplazar con"))
                });
                if w.lost_focus() {
                    let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
                    if enter {
                        one = true;
                        w.request_focus();
                    } else if esc {
                        close = true;
                    }
                }
                let filled = egui::Button::new(egui::RichText::new(pick("Replace", "Reemplazar")).color(c.on_accent))
                    .fill(c.accent)
                    .corner_radius(4.0);
                if ui.add_enabled(has, filled).clicked() {
                    one = true;
                }
                let outline =
                    egui::Button::new(egui::RichText::new(pick("Replace all", "Reemplazar todo")).color(c.accent))
                        .fill(egui::Color32::TRANSPARENT)
                        .stroke(egui::Stroke::new(1.0, c.accent))
                        .corner_radius(4.0);
                if ui.add_enabled(has, outline).clicked() {
                    all = true;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::icon_button(ui, Icon::Close, pick("Close (Esc)", "Cerrar (Esc)"), true).clicked() {
                    close = true;
                }
            });
        });
    });
    let (f3, shift_f3) = ui.input_mut(|i| {
        let back = i.consume_key(egui::Modifiers::SHIFT, Key::F3);
        (!back && i.consume_key(egui::Modifiers::NONE, Key::F3), back)
    });
    if f3 {
        go = 1;
    } else if shift_f3 {
        go = -1;
    }
    if go != 0 {
        st.find.anchor = None;
    }
    if go != 0 && n > 0 {
        st.find.current = (st.find.current as isize + go).rem_euclid(n as isize) as usize;
        st.find.scroll = true;
    }
    let with = crate::find::unescape(&st.find.with);
    let new_text = if one {
        st.find.matches.get(st.find.current).map(|r| span::replace(text, r.start, r.end, &with).0)
    } else if all && n > 0 {
        st.find.current = 0;
        Some(crate::find::replace_all(text, &st.find.matches, &with))
    } else {
        None
    };
    if let Some(t) = new_text {
        let before = std::mem::replace(text, t);
        st.history.record(&before, text, now);
        st.blocks = Blocks::new(text);
        st.hash = hash_str(text);
        st.find.key = 0;
        st.find.scroll = true;
        *changed = true;
    }
    if close {
        st.find.open = false;
        // La coincidencia actual queda seleccionada en el texto.
        if let Some(r) = st.find.matches.get(st.find.current).cloned() {
            let starts = st.blocks.starts();
            let idx = starts.partition_point(|&s0| s0 <= r.start).saturating_sub(1);
            if let (Some(c), Some(&s0)) = (st.blocks.chunks.get(idx), starts.get(idx)) {
                let len = c.content.chars().count();
                st.select = Some((c.uid, (r.start - s0).min(len), (r.end - s0).min(len)));
            }
        }
    }
}

/// El editor por bloques, con su propio desplazamiento. `id` identifica su estado entre cuadros.
pub fn show(ui: &mut Ui, id: Id, text: &mut String, hint: &str) -> Output {
    show_with(ui, id, text, hint, None)
}

/// Como [`show`], con los diagramas que la app sabe dibujar en su lugar.
pub fn show_with(
    ui: &mut Ui,
    id: Id,
    text: &mut String,
    hint: &str,
    diagrams: Option<Arc<dyn DiagramRenderer>>,
) -> Output {
    show_hooks(ui, id, text, hint, Hooks { diagrams, ..Default::default() })
}

/// Lo que la app le da al editor: quién dibuja diagramas e imágenes, de dónde sale el HTML al
/// pegar.
#[derive(Clone, Default)]
pub struct Hooks {
    pub diagrams: Option<Arc<dyn DiagramRenderer>>,
    /// Con ella, pegar HTML (de la web, Word, Google Docs…) pega su Markdown.
    pub paste: Option<Arc<dyn PasteSource>>,
    /// Corrector ortográfico: subraya y sugiere con clic derecho.
    pub spell: Option<Arc<crate::Speller>>,
    /// Dónde guardar las imágenes pegadas o soltadas sobre el editor.
    pub images: Option<Arc<dyn crate::ImageStore>>,
    /// Las notas que puede enlazar `[[` (la carpeta o bóveda del documento).
    pub notes: Option<Arc<dyn crate::NoteIndex>>,
    /// Quién dibuja las fórmulas en línea (`$…$`; recibe `$latex$`). Sin él se ven como código.
    pub math: Option<Arc<dyn DiagramRenderer>>,
    /// Zoom del documento (1.0 = la letra del tema); se acota a 50 %–300 %.
    pub zoom: Option<f32>,
    /// Ancho de la página en «em» (`None`: [`crate::COLUMN_EMS`]; infinito: toda la ventana). Ver
    /// [`PAGE_MEDIUM`], [`PAGE_WIDE`], [`PAGE_FULL`].
    pub page: Option<f32>,
    /// Margen a cada lado del texto, dentro del área que se desplaza (la barra queda en la orilla).
    pub gutter: Option<f32>,
    /// Números de línea (del Markdown) en el margen izquierdo, junto al texto con formato.
    pub line_numbers: bool,
    /// Solo para leer: se ve igual que al editar (desplazar, seleccionar, copiar, seguir enlaces),
    /// pero el texto no cambia, salvo marcar o desmarcar una tarea.
    pub read_only: bool,
}

/// Página mediana (como «Medio» de IureEditor 1.x: 48 em).
pub const PAGE_MEDIUM: f32 = 48.0;
/// Página ancha (64 em).
pub const PAGE_WIDE: f32 = 64.0;
/// Toda la ventana.
pub const PAGE_FULL: f32 = f32::INFINITY;

/// `after` es `before` con una sola casilla de tarea marcada o desmarcada.
fn is_task_toggle(before: &str, after: &str) -> bool {
    if before.len() != after.len() {
        return false;
    }
    let diffs: Vec<usize> =
        before.bytes().zip(after.bytes()).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect();
    let [i] = diffs.as_slice() else { return false };
    let mark = |c: Option<u8>| matches!(c, Some(b' ' | b'x' | b'X'));
    mark(before.as_bytes().get(*i).copied())
        && mark(after.as_bytes().get(*i).copied())
        && before.as_bytes().get(i.wrapping_sub(1)) == Some(&b'[')
        && before.as_bytes().get(i + 1) == Some(&b']')
}

/// Como [`show`], con los ganchos de la app.
pub fn show_hooks(ui: &mut Ui, id: Id, text: &mut String, hint: &str, hooks: Hooks) -> Output {
    if hooks.read_only {
        // Con el foco en el editor, lo que escribiría no llega (copiar y seleccionar todo, sí).
        let active = ui.ctx().data(|d| d.get_temp::<State>(id)).is_some_and(|s| s.active);
        if active {
            ui.input_mut(|i| {
                i.events.retain(|e| match e {
                    egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Cut | egui::Event::Ime(_) => false,
                    egui::Event::Key { key, modifiers, .. } => {
                        if modifiers.command {
                            matches!(key, Key::C | Key::A | Key::F)
                        } else {
                            !matches!(key, Key::Backspace | Key::Delete | Key::Enter | Key::Tab)
                        }
                    }
                    _ => true,
                });
            });
        }
        // Sobre una copia: si algo la cambiara (un clic en un dibujo), el texto queda igual. Lo único
        // que sí se acepta es marcar o desmarcar una tarea (`[ ]` ↔ `[x]`).
        let mut copy = text.clone();
        // Un clic simple sigue los enlaces (ver `crate::read_only_slot`); se restaura después por si
        // este editor está dentro de otro.
        let before = ui.data(|d| d.get_temp::<bool>(crate::read_only_slot()));
        ui.data_mut(|d| d.insert_temp(crate::read_only_slot(), true));
        let mut out = show_hooks(ui, id, &mut copy, hint, Hooks { read_only: false, ..hooks });
        ui.data_mut(|d| match before {
            Some(b) => {
                d.insert_temp(crate::read_only_slot(), b);
            }
            None => {
                d.remove::<bool>(crate::read_only_slot());
            }
        });
        out.changed = is_task_toggle(text, &copy);
        if out.changed {
            *text = copy;
        }
        return out;
    }
    let diagrams = hooks.diagrams.clone();
    let mut style = EditorStyle::from_ui(ui);
    if let Some(z) = hooks.zoom.filter(|z| z.is_finite()) {
        style.size *= z.clamp(crate::ZOOM_MIN, crate::ZOOM_MAX);
    }
    let skey = style_key(&style);
    let h = hash_str(text);
    let mut st = ui.data_mut(|d| d.remove_temp::<State>(id)).unwrap_or_default();
    let now = ui.input(|i| i.time);
    let mut changed = false;
    // Deshacer y rehacer son del documento entero (no de cada bloque): se toman antes que los
    // campos.
    if st.active && st.hash == h {
        let (undo, redo) = ui.input_mut(|i| {
            let shift_cmd = egui::Modifiers { shift: true, ..egui::Modifiers::COMMAND };
            let redo = i.consume_key(shift_cmd, Key::Z) || i.consume_key(egui::Modifiers::COMMAND, Key::Y);
            let undo = !redo && i.consume_key(egui::Modifiers::COMMAND, Key::Z);
            (undo, redo)
        });
        if undo || redo {
            let mut t = text.clone();
            let cursor = if undo { st.history.undo(&mut t) } else { st.history.redo(&mut t) };
            if let Some(byte) = cursor {
                let at = t.get(..byte).map_or(0, |p| p.chars().count());
                *text = t;
                st.blocks = Blocks::new(text);
                st.focus = Some(st.blocks.at_offset(at));
                st.span = None;
                changed = true;
            }
        }
    }
    let h = hash_str(text);
    if changed {
        st.hash = h;
    }
    if st.hash != h || st.blocks.chunks.is_empty() {
        // El anfitrión cambió el texto: se vuelve a partir y el cursor sigue en el mismo punto.
        let keep = st.blocks.chunks.iter().find_map(|c| {
            let fid = id.with(("block", c.uid));
            ui.memory(|m| m.has_focus(fid)).then(|| {
                let at = TextEditState::load(ui.ctx(), fid)
                    .and_then(|s| s.cursor.char_range())
                    .map_or(0, |r| r.primary.index.0);
                st.blocks.offset_of(c.uid).saturating_add(at)
            })
        });
        st.blocks = Blocks::new(text);
        st.hash = h;
        st.focus = keep.map(|g| st.blocks.at_offset(g));
        st.forget_cursor();
        st.caret = st.focus;
        st.anchor = st.focus;
        st.history.clear();
    }
    // Pegar HTML como Markdown (fuera de los bloques de código), antes que la selección y los
    // campos.
    // Imágenes: pegadas (Ctrl+V con una imagen y sin texto) o soltadas sobre el editor.
    if let Some(store) = hooks.images.as_ref() {
        let mut inserts: Vec<String> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        let dropped: Vec<std::path::PathBuf> = ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .take(50)
                .collect()
        });
        for p in dropped {
            match store.import(&p) {
                Ok(rel) => inserts.push(crate::image_store::markdown(&rel, None)),
                Err(e) => errors.push(e),
            }
        }
        if st.active {
            let (paste_text, ctrl_v, event_image) = ui.input(|i| {
                let t = i.events.iter().find_map(|e| match e {
                    egui::Event::Paste(t) => Some(t.clone()),
                    _ => None,
                });
                let v = i.events.iter().any(|e| {
                    matches!(e, egui::Event::Key { key: Key::V, pressed: true, modifiers: m, .. } if m.command && !m.shift)
                });
                // egui 0.37: Ctrl+V con solo una imagen en el portapapeles llega como `PasteImage`
                // (sin `Paste` ni la tecla V).
                let img = i.events.iter().find_map(|e| match e {
                    egui::Event::PasteImage(img) => Some(crate::image_store::PastedImage {
                        width: img.size[0],
                        height: img.size[1],
                        rgba: img.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect(),
                    }),
                    _ => None,
                });
                (t, v, img)
            });
            // Si hay texto, gana el texto (Word, la web…); una imagen sola se guarda.
            if paste_text.as_deref().is_none_or(|t| t.trim().is_empty())
                && (paste_text.is_some() || ctrl_v || event_image.is_some())
                && let Some(img) = event_image.or_else(|| hooks.paste.as_ref().and_then(|p| p.image()))
            {
                match store.save_pasted(&img) {
                    Ok(rel) => inserts
                        .push(crate::image_store::markdown(&rel, Some(iurefficient_ui::lang::pick("image", "imagen")))),
                    Err(e) => errors.push(e),
                }
            }
        }
        if let Some(e) = errors.first() {
            st.notice = Some((e.clone(), now + 6.0));
        }
        if !inserts.is_empty() {
            let md = inserts.join("\n\n");
            if st.active {
                // Cada imagen en su propio bloque (si no, no se dibuja en su lugar).
                let (_, line_start, line_end) = cursor_line_edges(ui, id, &st);
                let md = format!("{}{md}{}", if line_start { "" } else { "\n\n" }, if line_end { "" } else { "\n\n" });
                ui.input_mut(|i| {
                    i.events.retain(|e| !matches!(e, egui::Event::Paste(_)));
                    i.events.push(egui::Event::Paste(md));
                });
            } else if st.caret.is_some() || st.last_cell.is_some() {
                // Sin foco (se lo llevó el selector de archivos): donde estaba el cursor.
                changed |= apply_edit(ui.ctx(), id, &mut st, text, ExternalEdit::Block { md, caret: None });
            } else if let Some(last) = st.blocks.chunks.last() {
                // Nunca hubo cursor: al final del documento.
                st.focus = Some((last.uid, last.content.chars().count()));
                st.pending_paste = Some(format!("\n\n{md}"));
            }
        }
    }
    // Un pegado interno (una imagen soltada o guardada): ya es Markdown, no viene del portapapeles.
    let mut internal_paste = false;
    if st.active
        && let Some(md) = st.pending_paste.take()
    {
        ui.input_mut(|i| i.events.push(egui::Event::Paste(md)));
        internal_paste = true;
    }
    // Ctrl+Mayús+V: texto plano.
    if st.active
        && !internal_paste
        && let Some(p) = hooks.paste.as_ref()
        && !ui.input(|i| i.modifiers.shift)
        && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))))
    {
        let (focused, line_start, line_end) = cursor_line_edges(ui, id, &st);
        let in_code =
            focused.and_then(|i| st.blocks.chunks.get(i)).is_some_and(|c| crate::paste::in_code_block(&c.content));
        if !in_code {
            crate::paste::rewrite(ui, p.as_ref(), line_start, line_end);
        }
    }
    // Selección entre bloques: Ctrl+A la crea; con ella, teclas y portapapeles son del editor.
    // (En una celda de tabla, Ctrl+A es de la celda.)
    if st.active
        && st.span.is_none()
        && st.cell.is_none()
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::A))
    {
        let n = text.chars().count();
        st.span = (n > 0).then_some((0, n));
    }
    // Los atajos de formato y Tab, sobre todo lo seleccionado (no solo el bloque del cursor).
    if st.active
        && st.span.is_some()
        && let Some(e) = span_format(ui)
    {
        changed |= apply_edit(ui.ctx(), id, &mut st, text, e);
    }
    if let Some((a, head)) = st.span {
        let inside =
            ui.input(|i| if i.pointer.any_pressed() { i.pointer.interact_pos() } else { None }).is_some_and(|p| {
                st.rect.is_none_or(|r| r.contains(p)) && ui.ctx().layer_id_at(p).is_none_or(|l| l == ui.layer_id())
            });
        // Sin el foco (en la barra, en otro panel) la selección sigue, pero las teclas no son suyas.
        let op = if st.active { span_input(ui, a, head, inside) } else { inside.then_some(SpanOp::Clear) };
        let acted = op.is_some();
        let mut put = |st: &mut State, text: &mut String, with: &str| {
            let (new, cur) = span::replace(text, a, head, with);
            let before = std::mem::replace(text, new);
            st.history.record(&before, text, now);
            st.blocks = Blocks::new(text);
            st.hash = hash_str(text);
            st.focus = Some(st.blocks.at_offset(cur));
            st.span = None;
            changed = true;
        };
        match op {
            Some(SpanOp::Copy) => ui.ctx().copy_text(span::slice(text, a, head)),
            Some(SpanOp::Cut) => {
                ui.ctx().copy_text(span::slice(text, a, head));
                put(&mut st, text, "");
            }
            Some(SpanOp::Put(w)) => put(&mut st, text, &w),
            Some(SpanOp::Move(m)) => {
                let h2 = span::move_head(text, head, m);
                st.span = (h2 != a).then_some((a, h2));
                st.focus = Some(st.blocks.at_offset(h2));
            }
            Some(SpanOp::End(at)) => {
                st.span = None;
                st.focus = Some(st.blocks.at_offset(at));
            }
            Some(SpanOp::All) => {
                let n = text.chars().count();
                st.span = (n > 0).then_some((0, n));
            }
            Some(SpanOp::Clear) => st.span = None,
            None => {}
        }
        if acted {
            ui.ctx().request_repaint();
        }
    }
    // Buscar (Ctrl+F) y reemplazar (Ctrl+H).
    if st.active || st.find.open {
        let (f, h) = ui.input_mut(|i| {
            (i.consume_key(egui::Modifiers::COMMAND, Key::F), i.consume_key(egui::Modifiers::COMMAND, Key::H))
        });
        if f || h {
            // Desde el cursor; con algo seleccionado (de una línea), eso se busca desde su inicio.
            st.find.anchor = st.caret.map(|(u, p)| st.blocks.offset_of(u).saturating_add(p));
            if let Some((sel, at)) = selected_text(ui, id, &st, text)
                && !sel.is_empty()
                && !sel.contains('\n')
            {
                st.find.query = sel;
                st.find.anchor = Some(at);
            }
            st.find.key = 0;
            st.find.open = true;
            st.find.replace = h;
            st.find.focus_query = true;
            st.find.scroll = true;
        }
    }
    if st.find.open {
        find_bar(ui, id, &mut st, text, now, &mut changed);
    }
    if let Some((msg, until)) = st.notice.clone() {
        if now < until {
            ui.colored_label(ui.visuals().error_fg_color, msg);
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((until - now).max(0.1)));
        } else {
            st.notice = None;
        }
    }
    let finding = st.find.open && !st.find.matches.is_empty();
    let starts = (st.span.is_some() || finding).then(|| st.blocks.starts());
    // El bloque de la coincidencia actual (para desplazarse hasta él).
    let scroll_to = if finding && st.find.scroll {
        st.find.matches.get(st.find.current).and_then(|r| {
            let s = starts.as_ref()?;
            let idx = s.partition_point(|&s0| s0 <= r.start).saturating_sub(1);
            st.blocks.chunks.get(idx).map(|c| c.uid)
        })
    } else {
        None
    };
    let select_uid = st.select.map(|x| x.0);
    let shift = ui.input(|i| i.modifiers.shift);
    let pointer_busy = ui.input(|i| i.pointer.any_down() || i.pointer.any_released());
    // El cuadro de un clic en otro lado (la barra de formato): egui le quita el foco al campo aunque
    // se le acabe de dar, así que lo pendiente se vuelve a poner en el siguiente.
    let clicking = ui.input(|i| i.pointer.any_pressed() || i.pointer.any_released());
    let row_h = (style.size * crate::LINE_SPACING).max(1.0);
    let gap = (style.size * 0.75).round();
    // Antes de un título, más aire (como en un documento): un título va con lo que le sigue.
    let heading_gap = (style.size * 0.9).round();
    let mut act: Option<Act> = None;
    let mut active = false;
    let mut resp: Option<egui::Response> = None;
    let mut placed: Vec<(usize, egui::Pos2, Arc<egui::Galley>)> = Vec::new();
    // Arrastre que sale de su bloque: (bloque, ancla en él, puntero).
    let mut dragging: Option<(usize, usize, egui::Pos2)> = None;
    let area = egui::ScrollArea::vertical().id_salt(id.with("scroll")).auto_shrink([false, false]).show_viewport(
        ui,
        |ui, viewport| {
            // El texto en una columna de documento centrada (como un procesador de textos): con
            // ventanas anchas no se va de orilla a orilla.
            let gutter = hooks.gutter.filter(|g| g.is_finite()).unwrap_or(0.0).clamp(0.0, 200.0);
            let full = ui.available_width();
            let pad = gutter.min(full * 0.08);
            let inner = (full - 2.0 * pad).max(1.0);
            let ems = hooks.page.filter(|e| *e > 0.0).unwrap_or(crate::COLUMN_EMS);
            let col = inner.min(style.size * ems).max(inner.min(240.0));
            let mut column = ui.available_rect_before_wrap();
            column.min.x += pad + ((inner - col) / 2.0).floor();
            column.max.x = column.min.x + col;
            ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let width = ui.available_width();
                // Se dibuja una pantalla más arriba y abajo: desplazar no muestra huecos.
                let margin = viewport.height();
                let mut y = 0.0f32;
                let mut space = 0.0f32;
                let only = st.blocks.chunks.len() == 1;
                for i in 0..st.blocks.chunks.len() {
                    let pending = st.focus;
                    let before_heading =
                        st.blocks.chunks.get(i.saturating_add(1)).is_some_and(|n| heading_level(&n.content) > 0);
                    let Some(c) = st.blocks.chunks.get_mut(i) else { break };
                    if (c.width - width).abs() >= 1.0 {
                        c.height = estimate(&c.content, row_h, width, style.size);
                        c.width = width;
                    }
                    let fid = id.with(("block", c.uid));
                    let mut g = if c.born || c.sep.matches('\n').count() >= 2 { gap } else { 0.0 };
                    if before_heading && g > 0.0 {
                        g += heading_gap;
                    }
                    let wanted = pending.and_then(|(u, at)| (u == c.uid).then_some(at));
                    let focused = ui.memory(|m| m.has_focus(fid));
                    active |= focused || wanted.is_some();
                    let in_table = st.cell.is_some_and(|x| x.0 == c.uid) || st.cell_focus.is_some_and(|x| x.0 == c.uid);
                    // Una tabla editada como Markdown vuelve a cuadrícula al dejarla.
                    let picking = st.templates == Some(c.uid);
                    if c.raw && !focused && wanted.is_none() && !picking {
                        c.raw = false;
                    }
                    let seen = y + c.height + g >= viewport.min.y - margin && y <= viewport.max.y + margin;
                    let pinned = scroll_to == Some(c.uid) || select_uid == Some(c.uid);
                    if !(seen || focused || wanted.is_some() || in_table || pinned) {
                        space += c.height + g;
                        y += c.height + g;
                        continue;
                    }
                    if space > 0.0 {
                        ui.add_space(space);
                        space = 0.0;
                    }
                    // Un diagrama que la app sabe dibujar: la imagen en su lugar (con el foco en su
                    // campo se edita el código).
                    let mut diagram_error: Option<String> = None;
                    if let Some(r) = diagrams.as_ref()
                        && let Some(c) = st.blocks.chunks.get_mut(i)
                        && !c.raw
                        && !focused
                        && !picking
                        && r.accepts(&c.content)
                        && r.placement(&c.content) == crate::Placement::Replace
                    {
                        if wanted.is_some() {
                            // Entrar con las flechas: se edita el código.
                            c.raw = true;
                        } else {
                            let uid = c.uid;
                            // Un dibujo al principio del documento: arriba, una franja para escribir
                            // antes de él.
                            if i == 0 {
                                let (hit, gh) = gap_zone(ui, 0.0);
                                if hit && act.is_none() {
                                    act = Some(Act::BreakBefore(0));
                                }
                                y += gh;
                            }
                            // Una imagen (con su texto alternativo) o un diagrama.
                            let image_alt = crate::images::image_of(&c.content).map(|(_, alt)| alt);
                            let resp_d = match st.diagrams.get(ui.ctx(), r, &c.content) {
                                View::Failed(e) => {
                                    diagram_error = Some(e);
                                    None
                                }
                                View::Pending => {
                                    let h = c.height.max(48.0);
                                    let (rect, resp) =
                                        ui.allocate_exact_size(egui::vec2(width, h), egui::Sense::hover());
                                    ui.painter().text(
                                        rect.left_center() + egui::vec2(4.0, 0.0),
                                        egui::Align2::LEFT_CENTER,
                                        iurefficient_ui::lang::pick("Drawing the diagram…", "Dibujando el diagrama…"),
                                        egui::FontId::proportional(style.size * 0.9),
                                        style.muted,
                                    );
                                    Some(resp)
                                }
                                View::Image(tex, size) => {
                                    // Al ancho del editor y, como mucho, de este alto.
                                    let k = (width / size.x.max(1.0)).min(MAX_IMAGE_HEIGHT / size.y.max(1.0)).min(1.0);
                                    let (w, h) = (size.x * k, size.y * k);
                                    let pick = iurefficient_ui::lang::pick;
                                    let hover = if image_alt.is_some() {
                                        pick("Click to edit the image", "Clic para editar la imagen")
                                    } else {
                                        pick("Click to edit the diagram", "Clic para editar el diagrama")
                                    };
                                    let content_now =
                                        st.blocks.chunks.get(i).map(|c| c.content.clone()).unwrap_or_default();
                                    // Con zonas arrastrables (puntos de un cuadrante), el dibujo también se arrastra.
                                    let draggable =
                                        st.diagrams.hotspots(ui.ctx(), r, &content_now).iter().any(|s| s.draggable);
                                    let sense =
                                        if draggable { egui::Sense::click_and_drag() } else { egui::Sense::click() };
                                    let resp = ui
                                        .add(egui::Image::new((tex.id(), egui::vec2(w, h))).sense(sense))
                                        .on_hover_text(hover)
                                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                                    let pos = i + 1;
                                    resp.widget_info(|| {
                                        let label = match &image_alt {
                                            Some(alt) if !alt.trim().is_empty() => {
                                                format!("{} {pos}: {alt}", pick("Image", "Imagen"))
                                            }
                                            Some(_) => format!("{} {pos}", pick("Image", "Imagen")),
                                            None => format!("{} {pos}", pick("Diagram", "Diagrama")),
                                        };
                                        egui::WidgetInfo::labeled(egui::Role::Button, true, label)
                                    });
                                    let content =
                                        st.blocks.chunks.get(i).map(|c| c.content.clone()).unwrap_or_default();
                                    // Los nodos de un mapa mental: elegir uno y su barra.
                                    let spots = st.diagrams.hotspots(ui.ctx(), r, &content);
                                    let (on_node, node_act) =
                                        node_overlay(ui, fid.with("nodos"), &resp, size, &spots, r.as_ref(), &content);
                                    if resp.clicked() && !on_node {
                                        if let Some(c) = st.blocks.chunks.get_mut(i) {
                                            c.raw = true;
                                        }
                                        st.focus = Some((uid, 0));
                                    }
                                    let (n, caret, goto) = match node_act {
                                        Some(OverlayAct::Node(id, a)) => match r.node_action(&content, id, a) {
                                            Some((n, caret)) => (Some(n), caret, a == crate::NodeAction::Goto),
                                            None => (None, None, false),
                                        },
                                        Some(OverlayAct::Block(n, caret)) => (Some(n), caret, false),
                                        None => (None, None, false),
                                    };
                                    if let Some(n) = n
                                        && let Some(c) = st.blocks.chunks.get_mut(i)
                                    {
                                        let changed_text = c.content != n;
                                        c.content = n;
                                        if goto {
                                            c.raw = true;
                                            st.focus = Some((uid, caret.unwrap_or(0)));
                                        } else if changed_text && act.is_none() {
                                            act = Some(Act::Edited(i, 0));
                                        }
                                    }
                                    // Clic derecho: las opciones del diagrama (las da la app).
                                    let mut new_block: Option<String> = None;
                                    resp.context_menu(|ui| {
                                        if let Some(n) = r.menu(ui, &content) {
                                            new_block = Some(n);
                                            ui.close();
                                        }
                                    });
                                    if let Some(n) = new_block
                                        && let Some(c) = st.blocks.chunks.get_mut(i)
                                    {
                                        c.content = n;
                                        if act.is_none() {
                                            act = Some(Act::Edited(i, 0));
                                        }
                                    }
                                    Some(resp)
                                }
                            };
                            if let Some(rd) = resp_d {
                                let len = st.blocks.chunks.get(i).map_or(0, |c| c.content.chars().count());
                                find_tint(ui, &mut st, starts.as_ref(), i, len, rd.rect, scroll_to == Some(uid));
                                let dh = rd.rect.height();
                                if let Some(c) = st.blocks.chunks.get_mut(i) {
                                    c.height = dh;
                                }
                                if let (Some((a, b)), Some(starts)) = (st.span, starts.as_ref()) {
                                    let s0 = starts.get(i).copied().unwrap_or(0);
                                    if a.max(b) > s0 && a.min(b) <= s0 {
                                        ui.painter().rect_filled(
                                            rd.rect,
                                            0.0,
                                            ui.visuals().selection.bg_fill.gamma_multiply(0.4),
                                        );
                                    }
                                }
                                // Debajo de un dibujo, una franja para seguir escribiendo.
                                let (hit, gh) = gap_zone(ui, g);
                                if hit && act.is_none() {
                                    act = Some(Act::Break(i));
                                }
                                y += dh + gh;
                                continue;
                            }
                        }
                    }
                    // Una tabla: cuadrícula de celdas.
                    if let Some(grid) = st.blocks.chunks.get(i).filter(|c| !c.raw).and_then(|c| table_of(&c.content)) {
                        let uid = st.blocks.chunks.get(i).map_or(0, |c| c.uid);
                        let mut focus_to = st.cell_focus.and_then(|(u, r, cc)| (u == uid).then_some((r, cc)));
                        if let Some(at) = wanted {
                            focus_to = Some(if at == 0 { (0, 0) } else { (grid.rows.len().saturating_sub(1), 0) });
                            st.focus = None;
                        }
                        let cell_select = st.cell_select.filter(|_| focus_to.is_some());
                        if let Some((r, cc)) = focus_to {
                            if clicking {
                                st.cell_focus = Some((uid, r, cc));
                                ui.ctx().request_repaint();
                            } else {
                                st.cell_focus = None;
                                st.cell_select = None;
                            }
                        }
                        let bar = st.cell.and_then(|(u, r, cc)| (u == uid).then_some((r, cc))).or(focus_to);
                        let out = table_ui::show(ui, fid, &grid, &style, focus_to, cell_select, bar);
                        if let Some((r, cc)) = out.focused.or(focus_to) {
                            st.cell = Some((uid, r, cc));
                            st.last_cell = st.cell;
                            active = true;
                        }
                        if let Some((r, cc)) = out.focus_next {
                            st.cell_focus = Some((uid, r, cc));
                            st.cell = Some((uid, r, cc));
                            active = true;
                        }
                        match out.act {
                            Some(TableAct::Changed(md)) => {
                                if let Some(c) = st.blocks.chunks.get_mut(i) {
                                    c.content = md;
                                }
                                if act.is_none() {
                                    act = Some(Act::Table(i));
                                }
                            }
                            Some(TableAct::Leave(down)) => {
                                st.cell = None;
                                let to = if down {
                                    st.blocks.chunks.get(i + 1).map(|n| (n.uid, 0))
                                } else {
                                    i.checked_sub(1)
                                        .and_then(|j| st.blocks.chunks.get(j))
                                        .map(|p| (p.uid, p.content.chars().count()))
                                };
                                if let Some(f) = to
                                    && act.is_none()
                                {
                                    act = Some(Act::Focus(f));
                                }
                            }
                            Some(TableAct::Raw) => {
                                if let Some(c) = st.blocks.chunks.get_mut(i) {
                                    c.raw = true;
                                }
                                st.cell = None;
                                st.focus = Some((uid, 0));
                            }
                            None => {}
                        }
                        let len = st.blocks.chunks.get(i).map_or(0, |c| c.content.chars().count());
                        find_tint(ui, &mut st, starts.as_ref(), i, len, out.rect, scroll_to == Some(uid));
                        let th = out.rect.height();
                        if let Some(c) = st.blocks.chunks.get_mut(i) {
                            c.height = th;
                        }
                        // Dentro de una selección entre bloques: la tabla entera se ve seleccionada.
                        if let (Some((a, b)), Some(starts)) = (st.span, starts.as_ref()) {
                            let s0 = starts.get(i).copied().unwrap_or(0);
                            if a.max(b) > s0 && a.min(b) <= s0 {
                                ui.painter().rect_filled(
                                    out.rect,
                                    0.0,
                                    ui.visuals().selection.bg_fill.gamma_multiply(0.4),
                                );
                            }
                        }
                        let (hit, gh) = gap_zone(ui, g);
                        if hit && act.is_none() {
                            act = Some(Act::Break(i));
                        }
                        y += th + gh;
                        continue;
                    }
                    if focused {
                        st.cell = None;
                    }
                    if let Some(at) = wanted {
                        let mut s = TextEditState::load(ui.ctx(), fid).unwrap_or_default();
                        s.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(at))));
                        s.store(ui.ctx(), fid);
                        ui.memory_mut(|m| m.request_focus(fid));
                    }
                    if let Some((u, a, b)) = st.select
                        && select_uid == Some(u)
                        && st.blocks.chunks.get(i).is_some_and(|c| c.uid == u)
                    {
                        let mut s = TextEditState::load(ui.ctx(), fid).unwrap_or_default();
                        s.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(a), CCursor::new(b))));
                        s.store(ui.ctx(), fid);
                        ui.memory_mut(|m| m.request_focus(fid));
                        if clicking {
                            ui.ctx().request_repaint();
                        } else {
                            st.select = None;
                        }
                    }
                    if focused && act.is_none() {
                        act = block_key(ui, fid, &st.blocks, i);
                    }
                    // Un diagrama Mermaid en edición: el menú de plantillas (como la 1.x).
                    let mut templated = false;
                    if let Some(c) = st.blocks.chunks.get_mut(i)
                        && (focused || picking)
                        && crate::templates::is_mermaid(&c.content)
                    {
                        let (uid, open) = (c.uid, picking);
                        let mut toggle = false;
                        let mut chosen: Option<String> = None;
                        ui.horizontal(|ui| {
                            let pick = iurefficient_ui::lang::pick;
                            let r = ui.button(format!("{}…", pick("Template", "Plantilla"))).on_hover_text(pick(
                                "Replace the code with a template (Ctrl+Z undoes it)",
                                "Cambiar el código por una plantilla (Ctrl+Z lo deshace)",
                            ));
                            toggle = r.clicked();
                        });
                        if open {
                            egui::Frame::popup(ui.style()).show(ui, |ui| {
                                egui::ScrollArea::vertical().max_height(260.0).id_salt(("tpl", uid)).show(ui, |ui| {
                                    for (name, code) in crate::templates::mermaid() {
                                        if ui.selectable_label(false, name).clicked() {
                                            chosen = Some(code);
                                        }
                                    }
                                });
                            });
                        }
                        if let Some(code) = chosen {
                            c.content = crate::templates::replace_code(&c.content, &code);
                            st.templates = None;
                            st.focus = Some((uid, 0));
                            templated = true;
                        } else if toggle {
                            st.templates = if open { None } else { Some(uid) };
                            if open {
                                st.focus = Some((uid, 0));
                            }
                        }
                    } else if picking && !focused {
                        st.templates = None;
                    }
                    // Las fórmulas en línea del bloque que ya están dibujadas.
                    let mut maths: Vec<crate::MathImg> = Vec::new();
                    if let (Some(r), Some(c)) = (hooks.math.as_ref(), st.blocks.chunks.get(i))
                        && c.content.contains('$')
                    {
                        for latex in crate::inline_maths(&c.content) {
                            if let View::Image(tex, size) = st.diagrams.get(ui.ctx(), r, &format!("${latex}$")) {
                                maths.push(crate::MathImg { latex, tex: tex.id(), size });
                            }
                        }
                    }
                    // Un diagrama que se ve junto a su texto (un mapa mental con su lista): el dibujo
                    // debajo o a la derecha, siempre al día con lo que se escribe.
                    // Un diagrama en edición (su código a la vista) se ve debajo, al día con lo que
                    // se escribe (como IureEditor 1.x); mientras se vuelve a dibujar queda el último.
                    let place = match (diagrams.as_ref(), st.blocks.chunks.get(i)) {
                        (Some(r), Some(c)) if r.accepts(&c.content) => match r.placement(&c.content) {
                            crate::Placement::Replace => crate::Placement::Below,
                            p if !c.raw => p,
                            _ => crate::Placement::Replace,
                        },
                        _ => crate::Placement::Replace,
                    };
                    let mut side: Option<(egui::TextureHandle, egui::Vec2)> = None;
                    if place != crate::Placement::Replace
                        && let (Some(r), Some(c)) = (diagrams.as_ref(), st.blocks.chunks.get(i))
                    {
                        let uid = c.uid;
                        match st.diagrams.get(ui.ctx(), r, &c.content) {
                            View::Image(t, sz) => {
                                st.previews.insert(uid, (t.clone(), sz));
                                side = Some((t, sz));
                            }
                            View::Failed(e) => {
                                diagram_error = Some(e);
                                side = st.previews.get(&uid).cloned();
                            }
                            View::Pending => side = st.previews.get(&uid).cloned(),
                        }
                        if st.previews.len() > 32 {
                            st.previews.clear();
                        }
                    }
                    let Some(c) = st.blocks.chunks.get_mut(i) else { break };
                    let hint = if only && c.content.is_empty() { hint } else { "" };
                    let mut side_resp: Option<egui::Response> = None;
                    let run_field = |ui: &mut Ui, content: &mut String| {
                        field(
                            ui,
                            fid,
                            content,
                            hint,
                            1,
                            &style,
                            skey,
                            hooks.spell.as_deref(),
                            hooks.notes.as_deref(),
                            true,
                            &maths,
                        )
                    };
                    let (changed, out) = match (&side, place) {
                        (Some((tex, sz)), crate::Placement::Right) => {
                            let total = ui.available_width();
                            let left = (total * 0.4).clamp(160.0, total);
                            let (res, img) = ui
                                .horizontal_top(|ui| {
                                    let res = ui
                                        .allocate_ui(egui::vec2(left, 0.0), |ui| {
                                            ui.set_width(left);
                                            run_field(ui, &mut c.content)
                                        })
                                        .inner;
                                    let img = side_image(ui, tex, *sz, (total - left - 12.0).max(80.0));
                                    (res, img)
                                })
                                .inner;
                            side_resp = Some(img);
                            res
                        }
                        (Some((tex, sz)), _) => {
                            let res = run_field(ui, &mut c.content);
                            side_resp = Some(side_image(ui, tex, *sz, width));
                            res
                        }
                        _ => run_field(ui, &mut c.content),
                    };
                    c.height = out.response.response.rect.height();
                    if let Some(img) = &side_resp {
                        c.height = if place == crate::Placement::Right {
                            c.height.max(img.rect.height())
                        } else {
                            c.height + img.rect.height()
                        };
                        // Los nodos: elegir uno y su barra; la acción edita la lista y deja el
                        // cursor en la rama nueva.
                        if let (Some(r), Some((_, sz))) = (diagrams.as_ref(), side.as_ref()) {
                            let spots = st.diagrams.hotspots(ui.ctx(), r, &c.content);
                            let content = c.content.clone();
                            let (_, node_act) =
                                node_overlay(ui, fid.with("nodos"), img, *sz, &spots, r.as_ref(), &content);
                            let done = match node_act {
                                Some(OverlayAct::Node(id, a)) => r.node_action(&c.content, id, a),
                                Some(OverlayAct::Block(n, caret)) => Some((n, caret)),
                                None => None,
                            };
                            if let Some((n, caret)) = done {
                                if c.content != n {
                                    c.content = n;
                                    templated = true;
                                }
                                if let Some(at) = caret {
                                    st.focus = Some((c.uid, at));
                                }
                            }
                        }
                        // Clic derecho sobre el dibujo: sus opciones.
                        if let Some(r) = diagrams.as_ref() {
                            let content = c.content.clone();
                            let mut new_block: Option<String> = None;
                            img.context_menu(|ui| {
                                if let Some(n) = r.menu(ui, &content) {
                                    new_block = Some(n);
                                    ui.close();
                                }
                            });
                            if let Some(n) = new_block {
                                c.content = n;
                                templated = true;
                            }
                        }
                    }
                    let mut ch = c.height;
                    // Un diagrama con error: el código y, debajo, qué falla.
                    if let Some(e) = &diagram_error {
                        ch += ui.colored_label(ui.visuals().error_fg_color, e.as_str()).rect.height();
                        c.height = ch;
                    }
                    // Cada bloque con nombre para lectores de pantalla (el anfitrión nombra el que devuelve).
                    let pos = i + 1;
                    out.response.response.widget_info(|| {
                        let label = format!("{} {pos}", iurefficient_ui::lang::pick("Block", "Bloque"));
                        egui::WidgetInfo::labeled(egui::Role::MultilineTextInput, true, label)
                    });
                    if (changed || templated) && act.is_none() {
                        let at = out.state.cursor.char_range().map_or(0, |r| r.primary.index.0);
                        act = Some(Act::Edited(i, at));
                    }
                    let (uid, len) = (c.uid, c.content.chars().count());
                    // La parte de la selección entre bloques que cae en este bloque.
                    if let (Some((a, b)), Some(starts)) = (st.span, starts.as_ref()) {
                        let s0 = starts.get(i).copied().unwrap_or(0);
                        let (lo, hi) = (a.min(b), a.max(b));
                        if hi > s0 && lo <= s0 + len {
                            paint_span(
                                ui,
                                &out.galley,
                                out.galley_pos,
                                lo.saturating_sub(s0),
                                (hi - s0).min(len),
                                hi > s0 + len,
                            );
                        }
                    }
                    // Lo seleccionado se sigue viendo mientras el foco está en otra parte (un menú de
                    // la barra, el asistente): es sobre lo que actuarán.
                    if !focused
                        && st.span.is_none()
                        && st.last_cell.is_none()
                        && let (Some((cu, p)), Some((au, q))) = (st.caret, st.anchor)
                        && cu == uid
                        && au == uid
                        && p != q
                        && !ui.memory(|m| m.has_focus(fid))
                    {
                        paint_span(ui, &out.galley, out.galley_pos, p.min(q).min(len), p.max(q).min(len), false);
                    }
                    // Las coincidencias de la búsqueda en este bloque.
                    if finding && let Some(starts) = starts.as_ref() {
                        let s0 = starts.get(i).copied().unwrap_or(0);
                        let ms = &st.find.matches;
                        let k0 = ms.partition_point(|r| r.end <= s0);
                        for (k, r) in ms.iter().enumerate().skip(k0) {
                            if r.start > s0 + len {
                                break;
                            }
                            let color = if k == st.find.current { FIND_CURRENT } else { FIND_ALL };
                            paint_range(
                                ui,
                                &out.galley,
                                out.galley_pos,
                                r.start.saturating_sub(s0),
                                (r.end - s0).min(len),
                                r.end > s0 + len,
                                color,
                            );
                        }
                    }
                    if scroll_to == Some(uid) {
                        out.response.response.scroll_to_me(Some(egui::Align::Center));
                        st.find.scroll = false;
                    }
                    let r = &out.response.response;
                    let primary = out.state.cursor.char_range().map_or(0, |x| x.primary.index.0);
                    // Mayús+clic en otro bloque: selección desde el cursor que había.
                    if r.clicked()
                        && shift
                        && act.is_none()
                        && let Some((cu, cl)) = st.caret
                        && cu != uid
                        && let Some(fi) = st.blocks.index_of(cu)
                    {
                        act = Some(Act::Span { from: (fi, cl), to: (i, primary), caret: false });
                    }
                    if r.dragged()
                        && let Some(pp) = ui.input(|x| x.pointer.interact_pos())
                        && !r.rect.contains(pp)
                    {
                        let anchor = out.state.cursor.char_range().map_or(0, |x| x.secondary.index.0);
                        dragging = Some((i, anchor, pp));
                    }
                    if focused && !pointer_busy {
                        st.caret = Some((uid, primary));
                        let secondary = out.state.cursor.char_range().map_or(primary, |x| x.secondary.index.0);
                        st.anchor = Some((uid, secondary));
                        st.last_cell = None;
                    }
                    placed.push((i, out.galley_pos, Arc::clone(&out.galley)));
                    if wanted.is_some() {
                        out.response.response.scroll_to_me(None);
                        // El emergente del enlace toma el foco para su dirección: no se le quita.
                        if clicking && !crate::wys_ui::editing_link(ui, fid) {
                            ui.ctx().request_repaint();
                        } else {
                            st.focus = None;
                        }
                    }
                    if crate::wys_ui::editing_link(ui, fid) && select_uid == Some(uid) {
                        st.select = None;
                    }
                    if g > 0.0 {
                        ui.add_space(g);
                    }
                    y += ch + g;
                    if focused || resp.is_none() {
                        resp = Some(out.response.response);
                    }
                }
                if space > 0.0 {
                    ui.add_space(space);
                }
                // Números de línea: cada renglón que empieza una línea del Markdown lleva la suya, a
                // la izquierda del texto (con formato, sin pasar al código).
                if hooks.line_numbers {
                    let mut first = Vec::with_capacity(st.blocks.chunks.len());
                    let mut line = 1usize;
                    for c in &st.blocks.chunks {
                        first.push(line);
                        line = line
                            .saturating_add(c.content.matches('\n').count())
                            .saturating_add(c.sep.matches('\n').count());
                    }
                    let font = egui::FontId::monospace((style.size * 0.72).max(8.0));
                    let color = style.muted.gamma_multiply(0.8);
                    let x = column.min.x - 6.0;
                    let painter = ui.painter();
                    for (i, pos, galley) in &placed {
                        let mut n = first.get(*i).copied().unwrap_or(1);
                        let mut starts = true;
                        for row in &galley.rows {
                            // Las líneas vacías (renglones bajos) cuentan, pero no se numeran: si no, los
                            // números se enciman.
                            if starts && row.rect().height() >= style.size * 0.8 {
                                let y = pos.y + row.pos.y + row.rect().height() / 2.0;
                                painter.text(
                                    egui::pos2(x, y),
                                    egui::Align2::RIGHT_CENTER,
                                    n.to_string(),
                                    font.clone(),
                                    color,
                                );
                            }
                            if row.ends_with_newline {
                                n = n.saturating_add(1);
                            }
                            starts = row.ends_with_newline;
                        }
                    }
                }
                // Arrastrar fuera del bloque: la selección sigue en el bloque bajo el puntero.
                if let Some((di, anchor, pp)) = dragging
                    && act.is_none()
                    && let Some((j, gp, g)) = placed.iter().rev().find(|(_, gp, _)| gp.y <= pp.y).or(placed.first())
                {
                    if *j == di {
                        st.span = None;
                    } else {
                        let local = g.cursor_from_pos(pp - *gp).index.0;
                        act = Some(Act::Span { from: (di, anchor), to: (*j, local), caret: false });
                    }
                }
            });
        },
    );
    st.rect = Some(area.inner_rect);
    st.active = active;
    if !active {
        st.cell = None;
    }
    if let Some(a) = act {
        let (focus, edits) = match a {
            Act::Edited(i, at) => {
                // Si el bloque no se partió, el campo ya tiene su cursor: no se toca (volver a
                // ponerlo deshacía la composición de un acento, «´» + «a» → «´á»).
                let (uid, n) = (st.blocks.chunks.get(i).map(|c| c.uid), st.blocks.chunks.len());
                let f = st.blocks.edited(i, at);
                let same = st.blocks.chunks.len() == n && f.is_some_and(|(u, _)| Some(u) == uid);
                (if same { None } else { f }, true)
            }
            Act::Break(i) => (st.blocks.break_after(i), true),
            Act::BreakBefore(i) => (st.blocks.break_before(i), true),
            Act::MergePrev(i) => (st.blocks.merge_prev(i), true),
            Act::MergeNext(i) => (st.blocks.merge_next(i), true),
            Act::Focus(f) => (Some(f), false),
            Act::CodeExit(i, t) => {
                if let Some(c) = st.blocks.chunks.get_mut(i) {
                    c.content = t.trim_end_matches(['\n', '\r']).to_string();
                }
                let _ = st.blocks.edited(i, 0);
                (st.blocks.break_after(i), true)
            }
            Act::Table(i) => {
                // Se vuelve a partir por si acaso, pero el foco sigue en la celda.
                let _ = st.blocks.edited(i, 0);
                (None, true)
            }
            Act::Span { from, to, caret } => {
                let starts = st.blocks.starts();
                let at = |(i, l): (usize, usize)| starts.get(i).copied().unwrap_or(0).saturating_add(l);
                let (a, h) = (at(from), at(to));
                st.span = (a != h).then_some((a, h));
                (if caret { st.blocks.chunks.get(to.0).map(|c| (c.uid, to.1)) } else { None }, false)
            }
        };
        // Un cursor en un bloque que ya no existe no se pone.
        st.focus = focus.filter(|(u, _)| st.blocks.index_of(*u).is_some());
        if edits {
            let new = st.blocks.text();
            if new != *text {
                changed = true;
                let before = std::mem::replace(text, new);
                st.history.record(&before, text, now);
            }
            st.hash = hash_str(text);
        }
        ui.ctx().request_repaint();
    }
    ui.data_mut(|d| d.insert_temp(id, st));
    // La que nombra el anfitrión es siempre la de un campo de texto (nunca la de una imagen, un
    // diagrama o una tabla, que conservan sus propios nombres).
    let response = resp.unwrap_or_else(|| ui.allocate_response(egui::Vec2::ZERO, egui::Sense::hover()));
    Output { changed, response, link: crate::take_link(ui) }
}

/// Una edición que llega de fuera del editor (dictado por voz con IureVoz, enlaces
/// `iureditor://insert` y `iureditor://edit`), aunque la ventana no tenga el foco.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalEdit {
    /// Escribe el texto en el cursor.
    Insert(String),
    /// Borra la palabra antes del cursor.
    DeleteWord,
    /// Borra la línea del cursor.
    DeleteLine,
    /// Deshace el último paso.
    Undo,
    /// Rehace.
    Redo,
    /// Pone o quita marcas alrededor de la selección (`**` negrita, `*` cursiva, `~~` tachado,
    /// `` ` `` código); sin selección deja el cursor entre ellas.
    Wrap(String),
    /// Tipo de las líneas de la selección (título, viñeta, numerada, tarea); otra vez, lo quita.
    Line(edit::LineKind),
    /// Cita (`> `) en las líneas de la selección; si ya lo son, la quita.
    Quote,
    /// `[selección](url)`.
    Link,
    /// Color del texto o resaltado de la selección (`#RRGGBB`; `None` lo quita).
    Paint(edit::Paint, Option<String>),
    /// Cambia la selección por este texto (sin selección, lo escribe en el cursor).
    Replace(String),
    /// Las líneas de la selección (o la del cursor) como bloque de código; dentro de uno, lo quita.
    CodeBlock,
    /// Un bloque (tabla, regla, diagrama) en su propio párrafo tras la línea del cursor, sin partir
    /// lo escrito. El cursor queda en el carácter `caret` del bloque o, sin él, en un párrafo nuevo
    /// debajo; en una tabla, en su primera celda.
    Block { md: String, caret: Option<usize> },
    /// Sangra las líneas de lista de la selección (`true`: les quita sangría).
    Indent(bool),
}

impl State {
    /// El texto cambió por fuera: lo que se sabía del cursor ya no vale.
    fn forget_cursor(&mut self) {
        self.caret = None;
        self.anchor = None;
        self.span = None;
        self.select = None;
        self.cell = None;
        self.cell_focus = None;
        self.cell_select = None;
        self.last_cell = None;
    }

    /// El foco vuelve a donde estaba (tras pulsar un botón que no cambió nada).
    fn refocus(&mut self) {
        if let Some((_, head)) = self.span {
            self.focus = Some(self.blocks.at_offset(head));
        } else if let Some((u, p)) = self.caret {
            match self.anchor.filter(|a| a.0 == u && a.1 != p) {
                Some((_, q)) => self.select = Some((u, q, p)),
                None => self.focus = Some((u, p)),
            }
        }
    }
}

/// Lleva el cursor del editor `id` al carácter `at` del documento (y lo muestra): el esquema de una
/// app, un resultado de búsqueda.
pub fn focus_offset(ctx: &egui::Context, id: Id, text: &str, at: usize) {
    let mut st = ctx.data_mut(|d| d.remove_temp::<State>(id)).unwrap_or_default();
    let h = hash_str(text);
    if st.hash != h || st.blocks.chunks.is_empty() {
        st.blocks = Blocks::new(text);
        st.hash = h;
        st.history.clear();
    }
    let f = st.blocks.at_offset(at.min(text.chars().count()));
    st.forget_cursor();
    st.caret = Some(f);
    st.anchor = Some(f);
    st.focus = Some(f);
    ctx.data_mut(|d| d.insert_temp(id, st));
    ctx.request_repaint();
}

/// Abre la barra de buscar (o buscar y reemplazar) del editor `id`, como Ctrl+F / Ctrl+H: el menú
/// de una app.
pub fn open_find(ctx: &egui::Context, id: Id, text: &str, replace: bool) {
    let mut st = ctx.data_mut(|d| d.remove_temp::<State>(id)).unwrap_or_default();
    let h = hash_str(text);
    if st.hash != h || st.blocks.chunks.is_empty() {
        st.blocks = Blocks::new(text);
        st.hash = h;
        st.history.clear();
    }
    st.find.anchor = st.caret.map(|(u, p)| st.blocks.offset_of(u).saturating_add(p));
    st.find.key = 0;
    st.find.open = true;
    st.find.replace = replace;
    st.find.focus_query = true;
    st.find.scroll = true;
    ctx.data_mut(|d| d.insert_temp(id, st));
    ctx.request_repaint();
}

/// Selecciona todo el documento del editor `id` (como Ctrl+A).
pub fn select_all(ctx: &egui::Context, id: Id, text: &str) {
    let mut st = ctx.data_mut(|d| d.remove_temp::<State>(id)).unwrap_or_default();
    let h = hash_str(text);
    if st.hash != h || st.blocks.chunks.is_empty() {
        st.blocks = Blocks::new(text);
        st.hash = h;
        st.history.clear();
    }
    let n = text.chars().count();
    st.span = (n > 0).then_some((0, n));
    // Con el foco, para que copiar, borrar o teclear actúen sobre ella (sin mover la vista).
    st.focus = st.caret.filter(|c| st.blocks.index_of(c.0).is_some()).or(st.blocks.chunks.first().map(|c| (c.uid, 0)));
    ctx.data_mut(|d| d.insert_temp(id, st));
    ctx.request_repaint();
}

/// Dónde está el cursor del editor `id` (carácter del documento), si tuvo uno.
pub fn caret_offset(ctx: &egui::Context, id: Id, text: &str) -> Option<usize> {
    let st = ctx.data(|d| d.get_temp::<State>(id))?;
    if st.hash != hash_str(text) {
        return None;
    }
    st.caret.map(|(uid, pos)| st.blocks.offset_of(uid).saturating_add(pos))
}

/// La selección del editor `id` (caracteres del documento, de menor a mayor), si hay una dentro de
/// un bloque o entre bloques.
pub fn selection(ctx: &egui::Context, id: Id, text: &str) -> Option<(usize, usize)> {
    let st = ctx.data(|d| d.get_temp::<State>(id))?;
    if st.hash != hash_str(text) {
        return None;
    }
    if let Some((a, b)) = st.span {
        return (a != b).then_some((a.min(b), a.max(b)));
    }
    let caret = st.caret.map(|(uid, pos)| st.blocks.offset_of(uid).saturating_add(pos))?;
    let anchor = st
        .anchor
        .filter(|a| st.caret.is_some_and(|c| c.0 == a.0))
        .map(|(uid, pos)| st.blocks.offset_of(uid).saturating_add(pos))?;
    (anchor != caret).then_some((anchor.min(caret), anchor.max(caret)))
}

/// Aplica `edit` en el cursor (o la selección, también la que cruza bloques) del editor `id` —el
/// último que tuvo; sin cursor, al final—, como si se hubiera tecleado: un paso de deshacer, y el
/// foco vuelve al documento con la selección puesta o el cursor donde se sigue escribiendo. `true`
/// si cambió el texto.
pub fn apply_external(ctx: &egui::Context, id: Id, text: &mut String, edit: ExternalEdit) -> bool {
    let mut st = ctx.data_mut(|d| d.remove_temp::<State>(id)).unwrap_or_default();
    let h = hash_str(text);
    if st.hash != h || st.blocks.chunks.is_empty() {
        st.blocks = Blocks::new(text);
        st.hash = h;
        st.forget_cursor();
        st.history.clear();
    }
    let changed = apply_edit(ctx, id, &mut st, text, edit);
    ctx.data_mut(|d| d.insert_temp(id, st));
    ctx.request_repaint();
    changed
}

/// El atajo de formato (o Tab) de este cuadro, para una selección entre bloques.
fn span_format(ui: &Ui) -> Option<ExternalEdit> {
    use edit::LineKind as K;
    let cmd = egui::Modifiers::COMMAND;
    let shift_cmd = egui::Modifiers { shift: true, ..cmd };
    let alt_cmd = egui::Modifiers { alt: true, ..cmd };
    ui.input_mut(|i| {
        for (key, kind) in [(Key::Num7, K::Ordered), (Key::Num8, K::Bullet), (Key::Num9, K::Task)] {
            if crate::take_shortcut(i, shift_cmd, key) {
                return Some(ExternalEdit::Line(kind));
            }
        }
        for (key, n) in [(Key::Num1, 1u8), (Key::Num2, 2), (Key::Num3, 3)] {
            if crate::take_shortcut(i, alt_cmd, key) {
                return Some(ExternalEdit::Line(K::Heading(n)));
            }
        }
        if i.consume_key(shift_cmd, Key::X) {
            return Some(ExternalEdit::Wrap("~~".into()));
        }
        if i.consume_key(shift_cmd, Key::K) {
            return Some(ExternalEdit::Link);
        }
        if i.consume_key(cmd, Key::B) {
            return Some(ExternalEdit::Wrap("**".into()));
        }
        if i.consume_key(cmd, Key::I) {
            return Some(ExternalEdit::Wrap("*".into()));
        }
        // Mayús+Tab primero: sin modificadores también acepta Mayús.
        if i.consume_key(egui::Modifiers::SHIFT, Key::Tab) {
            return Some(ExternalEdit::Indent(true));
        }
        i.consume_key(egui::Modifiers::NONE, Key::Tab).then_some(ExternalEdit::Indent(false))
    })
}

fn byte_of(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map_or(text.len(), |(b, _)| b)
}

fn char_of(text: &str, byte: usize) -> usize {
    text.get(..byte).map_or(0, |p| p.chars().count())
}

/// Sin caracteres de control (lo que llega de fuera).
fn printable(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').collect()
}

/// Dónde empieza la palabra antes de `at` (bytes).
fn word_start(text: &str, at: usize) -> usize {
    let head = text.get(..at).unwrap_or_default().trim_end_matches([' ', '\t']);
    head.char_indices().rev().find(|(_, c)| c.is_whitespace()).map_or(0, |(b, c)| b + c.len_utf8())
}

/// Pone o quita un formato en línea a `[a, b)` (caracteres). `None`: nada que cambiar.
fn restyle(text: &str, a: usize, b: usize, style: &crate::wys::Style<'_>) -> Option<edit::Edit> {
    let (t, x, y) = crate::marks(text).restyle(text, byte_of(text, a), byte_of(text, b), style)?;
    Some(edit::Edit { sel_start: char_of(&t, x), sel_end: char_of(&t, y), text: t })
}

/// La edición, en la celda de tabla donde estaba el cursor. `None`: no había, o no es cosa de una
/// celda (un bloque nuevo va tras la tabla).
fn cell_edit(ctx: &egui::Context, id: Id, st: &mut State, text: &mut String, edit: &ExternalEdit) -> Option<bool> {
    use crate::wys::Style;
    let (uid, r, c) = st.last_cell.filter(|_| st.span.is_none())?;
    let i = st.blocks.index_of(uid)?;
    let chunk = st.blocks.chunks.get(i).filter(|c| !c.raw)?;
    let mut grid = table_of(&chunk.content)?;
    let end = chunk.content.chars().count();
    let cell = grid.rows.get(r)?.get(c)?.clone();
    let n = cell.chars().count();
    let range = TextEditState::load(ctx, table_ui::cell_id(id.with(("block", uid)), r, c))
        .and_then(|s| s.cursor.char_range())
        .map_or((n, n), |x| (x.primary.index.0.min(n), x.secondary.index.0.min(n)));
    let (a, b) = (range.0.min(range.1), range.0.max(range.1));
    let put = |a: usize, b: usize, with: &str| {
        let mut t = cell.clone();
        t.replace_range(byte_of(&cell, a)..byte_of(&cell, b), with);
        let at = a + with.chars().count();
        Some(edit::Edit { text: t, sel_start: at, sel_end: at })
    };
    let new = match edit {
        ExternalEdit::Insert(t) | ExternalEdit::Replace(t) if !t.contains('\n') => {
            put(if matches!(edit, ExternalEdit::Replace(_)) { a } else { b }, b, &printable(t))
        }
        ExternalEdit::Block { .. } | ExternalEdit::CodeBlock | ExternalEdit::Insert(_) | ExternalEdit::Replace(_) => {
            st.last_cell = None;
            st.caret = Some((uid, end));
            st.anchor = st.caret;
            return None;
        }
        ExternalEdit::Undo | ExternalEdit::Redo => return None,
        ExternalEdit::DeleteWord => put(char_of(&cell, word_start(&cell, byte_of(&cell, b))), b, ""),
        ExternalEdit::Wrap(m) if a == b => Some(edit::toggle_wrap(&cell, a, b, m)),
        ExternalEdit::Wrap(m) => restyle(&cell, a, b, &Style::Mark(m)),
        ExternalEdit::Paint(k, color) => restyle(&cell, a, b, &Style::Paint(*k, color.as_deref())),
        ExternalEdit::Link => Some(edit::link(&cell, a, b)),
        ExternalEdit::Line(_) | ExternalEdit::Quote | ExternalEdit::Indent(_) | ExternalEdit::DeleteLine => None,
    };
    st.cell = Some((uid, r, c));
    st.cell_focus = st.cell;
    let Some(e) = new.filter(|e| e.text != cell) else {
        st.cell_select = Some((a, b));
        return Some(false);
    };
    st.cell_select = Some((e.sel_start, e.sel_end));
    *grid.rows.get_mut(r)?.get_mut(c)? = e.text;
    if let Some(ch) = st.blocks.chunks.get_mut(i) {
        ch.content = grid.to_markdown();
    }
    let before = std::mem::replace(text, st.blocks.text());
    st.history.record(&before, text, ctx.input(|i| i.time));
    st.hash = hash_str(text);
    Some(true)
}

/// Dónde (byte) va un bloque nuevo con el cursor en `at` (carácter): tras la línea del cursor en un
/// párrafo, tras el bloque entero en lo demás (una lista, una cita, código, otra tabla) y antes si
/// el cursor está al principio. `blank`: el cursor está en una línea vacía, ahí mismo.
fn block_place(text: &str, at: usize, blank: bool) -> usize {
    let b = Blocks::new(text);
    let (uid, rel) = b.at_offset(at);
    let Some(c) = b.index_of(uid).and_then(|i| b.chunks.get(i)).filter(|c| !blank && !c.content.is_empty()) else {
        return byte_of(text, at);
    };
    let start = byte_of(text, b.offset_of(uid));
    if rel == 0 {
        return start;
    }
    let end = start + c.content.len();
    let plain = c.content.lines().all(|l| edit::body_start(l) == 0 && !l.starts_with(['|', '<', ' ', '\t']))
        && !c.content.starts_with("```")
        && !c.content.starts_with("~~~");
    let from = byte_of(text, at);
    if plain { text.get(from..end).and_then(|t| t.find('\n')).map_or(end, |n| from + n) } else { end }
}

/// Aplica la edición sobre el estado del editor ([`apply_external`]).
fn apply_edit(ctx: &egui::Context, id: Id, st: &mut State, text: &mut String, edit: ExternalEdit) -> bool {
    use crate::wys::Style;
    use crate::wys_ui::Request;
    if let Some(done) = cell_edit(ctx, id, st, text, &edit) {
        return done;
    }
    st.last_cell = None;
    let total = text.chars().count();
    // Sin cursor: escribir va al final; lo demás, a la última línea con texto.
    let raw = matches!(
        edit,
        ExternalEdit::Insert(_) | ExternalEdit::Replace(_) | ExternalEdit::DeleteWord | ExternalEdit::DeleteLine
    );
    let had_caret = st.caret.is_some();
    if !had_caret && !raw {
        let f = st.blocks.at_offset(text.trim_end_matches(['\n', '\r']).chars().count());
        st.caret = Some(f);
        st.anchor = Some(f);
    }
    let place = |st: &State, f: Option<Focus>, or: usize| {
        f.map_or(or, |(uid, pos)| st.blocks.offset_of(uid).saturating_add(pos)).min(total)
    };
    let (mut anchor, mut caret) = match st.span {
        Some((a, h)) => (a.min(total), h.min(total)),
        None => {
            let c = place(st, st.caret, total);
            (place(st, st.anchor.filter(|a| st.caret.is_some_and(|c| c.0 == a.0)), c), c)
        }
    };
    let (mut lo, mut hi) = (caret.min(anchor), caret.max(anchor));

    // UX-37: el enlace se pide en su emergente y el formato sin selección espera a lo que se
    // escriba (nada de `[texto](url)` ni `****` a la vista): lo atiende el bloque del cursor.
    let ask = match &edit {
        ExternalEdit::Link => Some(Request::Link),
        ExternalEdit::Wrap(mark) if lo == hi => Some(Request::Wrap(mark.clone())),
        ExternalEdit::Paint(kind, Some(color)) if lo == hi => edit::hex_color(color).map(|c| {
            let (open, close) = edit::paint_tags(*kind, &c);
            Request::Around(open, close.to_string())
        }),
        _ => None,
    };
    if let Some(ask) = ask {
        if lo < hi {
            // Un enlace no cruza líneas: el texto elegido de la primera.
            let (lb, hb) = (byte_of(text, lo), byte_of(text, hi));
            let ls = text.get(..lb).and_then(|t| t.rfind('\n')).map_or(0, |i| i + 1);
            let line = text.get(ls..).and_then(|t| t.split('\n').next()).unwrap_or("");
            let from = lb.max(ls + edit::body_start(line));
            let to = hb.min(ls + line.len()).max(from);
            let f = st.blocks.at_offset(char_of(text, from));
            st.anchor = Some(f);
            st.caret = Some((f.0, f.1 + text.get(from..to).map_or(0, |t| t.chars().count())));
        }
        st.span = None;
        if let Some((uid, _)) = st.caret {
            crate::wys_ui::request(ctx, id.with(("block", uid)), ask);
        }
        st.refocus();
        return false;
    }

    // Un párrafo vacío (recién abierto con Intro) no está en el texto: se escribe su línea para
    // actuar en ella y no en el bloque de al lado.
    let undo = matches!(edit, ExternalEdit::Undo | ExternalEdit::Redo);
    let empty =
        st.caret.filter(|_| st.span.is_none() && !undo).map(|c| c.0).filter(|u| {
            st.blocks.index_of(*u).and_then(|i| st.blocks.chunks.get(i)).is_some_and(|c| c.content.is_empty())
        });
    let mut work = text.clone();
    if let Some(uid) = empty {
        let mut b = st.blocks.clone();
        if let Some(c) = b.index_of(uid).and_then(|i| b.chunks.get_mut(i)) {
            c.content.push('x');
        }
        work = b.text();
        caret = b.offset_of(uid);
        let at = byte_of(&work, caret);
        if work.get(at..at + 1) == Some("x") {
            work.remove(at);
        }
        (anchor, lo, hi) = (caret, caret, caret);
    }

    // Selección que dejar puesta tras la edición (caracteres del documento).
    let mut keep: Option<(usize, usize)> = None;
    // Un bloque nuevo: (dónde empieza, dónde va el cursor en él).
    let mut block: Option<(usize, Option<usize>)> = None;
    let mut below = false;
    let mut take = |e: Option<edit::Edit>, work: &mut String| {
        e.map(|e| {
            keep = Some((e.sel_start, e.sel_end));
            *work = e.text;
            e.sel_end
        })
    };
    // Código sin selección donde no hay un párrafo que convertir (una lista, una tabla…): uno vacío.
    let edit = match edit {
        ExternalEdit::CodeBlock if lo == hi && empty.is_none() => {
            let (uid, _) = st.blocks.at_offset(caret);
            let content =
                st.blocks.index_of(uid).and_then(|i| st.blocks.chunks.get(i)).map_or("", |c| c.content.as_str());
            let fenced = content.starts_with("```") || content.starts_with("~~~");
            if !fenced && content.lines().any(|l| edit::body_start(l) > 0 || l.starts_with(['|', '<'])) {
                ExternalEdit::Block { md: "```\n\n```".into(), caret: Some(4) }
            } else {
                ExternalEdit::CodeBlock
            }
        }
        e => e,
    };
    let new_caret = match edit {
        ExternalEdit::Replace(with) => {
            let with = printable(&with);
            (lo != hi || !with.is_empty()).then(|| {
                let (lb, hb) = (byte_of(&work, lo), byte_of(&work, hi));
                work.replace_range(lb..hb, &with);
                below = with.ends_with('\n');
                lo + with.chars().count()
            })
        }
        ExternalEdit::Insert(ins) => {
            let ins = printable(&ins);
            (!ins.is_empty()).then(|| {
                let at = byte_of(&work, caret);
                below = ins.ends_with('\n');
                // La línea en blanco que ya hay debajo no se repite.
                let again = below && work.get(at..).is_some_and(|t| t.starts_with("\n\n"));
                let ins = if again { ins.trim_end_matches('\n') } else { ins.as_str() };
                work.insert_str(at, ins);
                caret + ins.chars().count()
            })
        }
        ExternalEdit::DeleteWord | ExternalEdit::DeleteLine if empty.is_some() => None,
        ExternalEdit::DeleteWord => {
            let at = byte_of(&work, caret);
            let start = word_start(&work, at);
            (start < at).then(|| {
                work.replace_range(start..at, "");
                char_of(&work, start)
            })
        }
        ExternalEdit::DeleteLine => {
            let at = byte_of(&work, caret);
            let start = work.get(..at).and_then(|p| p.rfind('\n')).map_or(0, |b| b + 1);
            let end = work.get(at..).and_then(|r| r.find('\n')).map_or(work.len(), |b| at + b + 1);
            (start < end).then(|| {
                work.replace_range(start..end, "");
                char_of(&work, start)
            })
        }
        ExternalEdit::Undo => st.history.undo(&mut work).map(|b| char_of(&work, b)),
        ExternalEdit::Redo => st.history.redo(&mut work).map(|b| char_of(&work, b)),
        ExternalEdit::Wrap(mark) => take(restyle(&work, lo, hi, &Style::Mark(&mark)), &mut work),
        ExternalEdit::Paint(kind, color) => {
            take(restyle(&work, lo, hi, &Style::Paint(kind, color.as_deref())), &mut work)
        }
        ExternalEdit::Line(kind) => take(edit::set_line_kind(&work, anchor, caret, kind), &mut work),
        ExternalEdit::Quote => take(edit::toggle_quote(&work, anchor, caret), &mut work),
        ExternalEdit::CodeBlock => take(edit::toggle_code_block(&work, anchor, caret), &mut work),
        ExternalEdit::Indent(outdent) => take(edit::indent_lines(&work, lo, hi, outdent), &mut work),
        ExternalEdit::Block { md, caret: inner } => {
            let md = printable(&md);
            let md = md.trim_matches(['\n', '\r']);
            (!md.is_empty()).then(|| {
                let at = if had_caret { hi } else { hi.max(1) };
                let p = block_place(&work, at, empty.is_some());
                let head = work.get(..p).unwrap_or("").trim_end_matches(['\n', '\r']);
                let tail = work.get(p..).unwrap_or("").trim_start_matches(['\n', '\r']);
                let mut out = head.to_string();
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                let start = out.chars().count();
                out.push_str(md);
                out.push_str(if tail.is_empty() { "\n" } else { "\n\n" });
                out.push_str(tail);
                work = out;
                block = Some((start, inner));
                start
            })
        }
        // Atendido arriba.
        ExternalEdit::Link => None,
    };
    let Some(at) = new_caret else {
        // Nada que cambiar: el documento recupera el foco, con lo que tenía.
        if had_caret || !raw {
            st.refocus();
        }
        return false;
    };
    let before = std::mem::replace(text, work);
    if *text != before && !undo {
        st.history.record(&before, text, ctx.input(|i| i.time));
    }
    st.blocks = Blocks::new(text);
    st.hash = hash_str(text);
    st.forget_cursor();
    let mut f = st.blocks.at_offset(at);
    let index = st.blocks.index_of(f.0);
    if let Some((start, inner)) = block {
        let table = index.and_then(|i| st.blocks.chunks.get(i)).and_then(|c| table_of(&c.content));
        if let Some(g) = table {
            // Lista para escribir: la primera celda, con su texto de muestra seleccionado.
            let n = g.rows.first().and_then(|r| r.first()).map_or(0, |c| c.chars().count());
            st.cell_focus = Some((f.0, 0, 0));
            st.cell_select = Some((0, n));
            st.last_cell = st.cell_focus;
            return true;
        }
        match inner {
            Some(n) => f = st.blocks.at_offset(start + n),
            None => f = index.and_then(|i| st.blocks.break_after(i)).unwrap_or(f),
        }
    } else if below
        && index
            .and_then(|i| st.blocks.chunks.get(i))
            .is_some_and(|c| !c.content.is_empty() && f.1 >= c.content.chars().count())
    {
        // Lo escrito acaba en un salto: se sigue en un párrafo nuevo, no pegado al anterior.
        f = index.and_then(|i| st.blocks.break_after(i)).unwrap_or(f);
    }
    st.caret = Some(f);
    st.anchor = Some(f);
    st.focus = Some(f);
    // La selección sigue puesta, en su bloque o entre varios.
    if let Some((a, b)) = keep.filter(|(a, b)| a != b) {
        let (fa, fb) = (st.blocks.at_offset(a), st.blocks.at_offset(b));
        if fa.0 == fb.0 {
            st.select = Some((fa.0, fa.1, fb.1));
            st.anchor = Some(fa);
            st.focus = None;
        } else {
            st.span = Some((a, b));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_task_tick_counts_as_a_toggle() {
        assert!(super::is_task_toggle("- [ ] uno\n", "- [x] uno\n"));
        assert!(super::is_task_toggle("- [X] uno\n", "- [ ] uno\n"));
        assert!(!super::is_task_toggle("- [ ] uno\n", "- [ ] unx\n"), "otro cambio");
        assert!(!super::is_task_toggle("a [ ] b", "a [x] c"), "dos cambios");
        assert!(!super::is_task_toggle("uno", "unos"));
    }

    #[test]
    fn heading_levels_follow_markdown() {
        assert_eq!(super::heading_level("# Uno"), 1);
        assert_eq!(super::heading_level("### Tres\ntexto"), 3);
        assert_eq!(super::heading_level("#"), 1);
        assert_eq!(super::heading_level("#etiqueta"), 0);
        assert_eq!(super::heading_level("####### siete"), 0);
        assert_eq!(super::heading_level("texto"), 0);
    }

    use super::*;
    use proptest::prelude::*;

    fn contents(b: &Blocks) -> Vec<&str> {
        b.chunks.iter().map(|c| c.content.as_str()).collect()
    }

    /// Dictado por voz (IureVoz): escribir y borrar en el cursor sin que la ventana tenga el foco.
    #[test]
    fn external_edits_go_to_the_caret_and_undo() {
        let ctx = egui::Context::default();
        let id = Id::unique("externo");
        let mut text = "Hola mundo\nsegunda línea\n".to_string();
        // Sin cursor: al final.
        assert!(apply_external(&ctx, id, &mut text, ExternalEdit::Insert(" X".into())));
        assert_eq!(text, "Hola mundo\nsegunda línea\n X");
        // Con cursor después de «Hola».
        let mut st = ctx.data_mut(|d| d.remove_temp::<State>(id)).unwrap_or_default();
        st.caret = Some(st.blocks.at_offset(4));
        ctx.data_mut(|d| d.insert_temp(id, st));
        assert!(apply_external(&ctx, id, &mut text, ExternalEdit::Insert(",\u{7}".into())));
        assert_eq!(text, "Hola, mundo\nsegunda línea\n X", "sin caracteres de control");
        assert!(apply_external(&ctx, id, &mut text, ExternalEdit::DeleteWord));
        assert_eq!(text, " mundo\nsegunda línea\n X");
        assert!(apply_external(&ctx, id, &mut text, ExternalEdit::DeleteLine));
        assert_eq!(text, "segunda línea\n X");
        assert!(!apply_external(&ctx, id, &mut text, ExternalEdit::Insert(String::new())));
        for _ in 0..3 {
            assert!(apply_external(&ctx, id, &mut text, ExternalEdit::Undo));
        }
        assert_eq!(text, "Hola mundo\nsegunda línea\n X");
        // Si el anfitrión cambió el texto, la historia anterior no se aplica.
        text = "otro".into();
        assert!(!apply_external(&ctx, id, &mut text, ExternalEdit::Undo));
        assert!(apply_external(&ctx, id, &mut text, ExternalEdit::DeleteWord));
        assert_eq!(text, "");
    }

    /// La selección se lee y se reemplaza desde fuera (el asistente de la app).
    #[test]
    fn the_selection_is_read_and_replaced() {
        let ctx = egui::Context::default();
        let id = Id::unique("seleccion");
        let mut text = "Hola mundo cruel\n".to_string();
        assert_eq!(selection(&ctx, id, &text), None);
        let mut st = ctx.data_mut(|d| d.remove_temp::<State>(id)).unwrap_or_default();
        st.blocks = Blocks::new(&text);
        st.hash = hash_str(&text);
        st.caret = Some(st.blocks.at_offset(10));
        st.anchor = Some(st.blocks.at_offset(5));
        ctx.data_mut(|d| d.insert_temp(id, st));
        assert_eq!(selection(&ctx, id, &text), Some((5, 10)));
        assert!(apply_external(&ctx, id, &mut text, ExternalEdit::Replace("mundo amable".into())));
        assert_eq!(text, "Hola mundo amable cruel\n");
    }

    /// La barra de formato de una app: negrita sobre la selección, título, cita, enlace, rehacer.
    #[test]
    fn format_actions_use_the_selection() {
        let ctx = egui::Context::default();
        let id = Id::unique("formato");
        let mut text = "Hola mundo\n\nsegunda".to_string();
        apply_external(&ctx, id, &mut text, ExternalEdit::Insert(String::new()));
        // Selección de «mundo» en el primer bloque.
        let mut st = ctx.data_mut(|d| d.remove_temp::<State>(id)).unwrap_or_default();
        st.blocks = Blocks::new(&text);
        st.hash = hash_str(&text);
        let uid = st.blocks.chunks.first().map_or(0, |c| c.uid);
        st.caret = Some((uid, 10));
        st.anchor = Some((uid, 5));
        ctx.data_mut(|d| d.insert_temp(id, st));
        assert!(apply_external(&ctx, id, &mut text, ExternalEdit::Wrap("**".into())));
        assert_eq!(text, "Hola **mundo**\n\nsegunda");
        let st = ctx.data(|d| d.get_temp::<State>(id)).unwrap_or_default();
        assert!(st.select.is_some_and(|(_, a, b)| b - a == 5), "la selección sigue sobre «mundo»");
        // Título en la línea del cursor.
        assert!(apply_external(&ctx, id, &mut text, ExternalEdit::Line(edit::LineKind::Heading(2))));
        assert!(text.starts_with("## Hola **mundo**"), "{text}");
        // Cita y la quita.
        assert!(apply_external(&ctx, id, &mut text, ExternalEdit::Quote));
        assert!(text.starts_with("> ## Hola"), "{text}");
        assert!(apply_external(&ctx, id, &mut text, ExternalEdit::Quote));
        assert!(text.starts_with("## Hola"), "{text}");
        // Deshacer y rehacer.
        assert!(apply_external(&ctx, id, &mut text, ExternalEdit::Undo));
        assert!(text.starts_with("> ## Hola"), "{text}");
        assert!(apply_external(&ctx, id, &mut text, ExternalEdit::Redo));
        assert!(text.starts_with("## Hola"), "{text}");
        assert!(caret_offset(&ctx, id, &text).is_some());
        assert!(caret_offset(&ctx, id, "otro").is_none(), "texto distinto: no se sabe");
    }

    #[test]
    fn splits_into_blocks_and_joins_back() {
        let t = "# Título\n\nUno\ndos  \n\n- a\n- b\n\n```\nx\n\ny\n```\n";
        let b = Blocks::new(t);
        assert_eq!(contents(&b), ["# Título", "Uno\ndos  ", "- a\n- b", "```\nx\n\ny\n```"]);
        assert_eq!(b.text(), t);
        assert_eq!(Blocks::new("").text(), "");
        assert_eq!(Blocks::new("a\r\n\r\nb").text(), "a\r\n\r\nb");
    }

    #[test]
    fn two_enters_split_a_block() {
        let mut b = Blocks::new("uno dos\n\ntres\n");
        // «uno» Intro Intro «dos»: el cursor queda al inicio de «dos».
        if let Some(c) = b.chunks.get_mut(0) {
            c.content = "uno\n\ndos".into();
        }
        let f = b.edited(0, 5);
        assert_eq!(contents(&b), ["uno", "dos", "tres"]);
        assert_eq!(f, b.chunks.get(1).map(|c| (c.uid, 0)));
        assert_eq!(b.text(), "uno\n\ndos\n\ntres\n");
    }

    #[test]
    fn enter_at_the_end_opens_a_block_that_writes_nothing_while_empty() {
        let mut b = Blocks::new("uno\n\ntres");
        let f = b.break_after(0);
        assert_eq!(b.text(), "uno\n\ntres", "vacío no cambia el documento");
        let uid = f.map(|f| f.0);
        if let Some(c) = b.chunks.get_mut(1) {
            c.content = "dos".into();
        }
        b.edited(1, 3);
        assert_eq!(b.text(), "uno\n\ndos\n\ntres");
        // Al final de un documento sin salto final.
        let mut b = Blocks::new("uno");
        b.break_after(0);
        if let Some(c) = b.chunks.get_mut(1) {
            c.content = "dos".into();
        }
        assert_eq!(b.text(), "uno\n\ndos\n", "al final del documento, un solo salto");
        assert!(uid.is_some());
    }

    #[test]
    fn backspace_and_delete_join_blocks() {
        let mut b = Blocks::new("uno\n\ndos\n\ntres\n");
        let f = b.merge_prev(1);
        assert_eq!(contents(&b), ["unodos", "tres"]);
        assert_eq!(f, b.chunks.first().map(|c| (c.uid, 3)));
        let f = b.merge_next(0);
        assert_eq!(contents(&b), ["unodostres"]);
        assert_eq!(f, b.chunks.first().map(|c| (c.uid, 6)));
        assert_eq!(b.text(), "unodostres\n");
        assert_eq!(b.merge_prev(0), None);
        assert_eq!(b.merge_next(0), None);
        // Un bloque nuevo y vacío solo se quita.
        let mut b = Blocks::new("uno\n");
        b.break_after(0);
        let f = b.merge_prev(1);
        assert_eq!(contents(&b), ["uno"]);
        assert_eq!(f, b.chunks.first().map(|c| (c.uid, 3)));
    }

    #[test]
    fn offsets_find_the_same_point_after_reparsing() {
        let b = Blocks::new("uno\n\ndós\n\ntres");
        let dos = b.chunks.get(1).map_or(0, |c| c.uid);
        assert_eq!(b.offset_of(dos), 5);
        let again = Blocks::new("uno\n\ndós\n\ntres");
        assert_eq!(again.at_offset(5 + 2), again.chunks.get(1).map_or((0, 0), |c| (c.uid, 2)));
        // En el espacio entre bloques: al final del texto del anterior.
        assert_eq!(again.at_offset(4), again.chunks.first().map_or((0, 0), |c| (c.uid, 3)));
        // Más allá del final: al final del último.
        assert_eq!(again.at_offset(999), again.chunks.get(2).map_or((0, 0), |c| (c.uid, 4)));
    }

    #[test]
    fn starts_match_the_written_document() {
        let mut b = Blocks::new("uno");
        b.break_after(0);
        if let Some(c) = b.chunks.get_mut(1) {
            c.content = "dos".into();
        }
        b.break_after(1);
        let t = b.text();
        let chars: Vec<char> = t.chars().collect();
        for (c, s) in b.chunks.iter().zip(b.starts()) {
            let got: String = chars.iter().skip(s).take(c.content.chars().count()).collect();
            assert_eq!(got, c.content, "{t:?}");
        }
    }

    #[test]
    fn enter_closes_paragraphs_but_not_open_fences() {
        assert!(closes("párrafo"));
        assert!(closes("# Título"));
        assert!(!closes("```rust\nfn f() {}"));
        assert!(!closes(""));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]
        /// Partir en bloques y juntar nunca cambia el documento.
        #[test]
        fn blocks_are_lossless(md in "(\\PC|#|> |- |```|\\| |---|\n|  |\r\n){0,200}") {
            prop_assert_eq!(Blocks::new(&md).text(), md);
        }

        /// Editar un bloque (y volver a partirlo) solo cambia ese trozo del documento.
        #[test]
        fn editing_one_block_keeps_the_rest(md in "(\\PC|#|- |```|\n){0,120}", ins in "(\\PC|\n){0,8}") {
            let mut b = Blocks::new(&md);
            let n = b.chunks.len();
            let i = n / 2;
            let before: String = b.chunks.iter().take(i).map(|c| format!("{}{}", c.content, c.sep)).collect();
            let after: String = b.chunks.iter().skip(i + 1).map(|c| format!("{}{}", c.content, c.sep)).collect();
            let mut cursor = 0;
            if let Some(c) = b.chunks.get_mut(i) {
                c.content.push_str(&ins);
                cursor = c.content.chars().count();
            }
            b.edited(i, cursor);
            let t = b.text();
            prop_assert!(t.starts_with(&before));
            prop_assert!(t.ends_with(&after));
        }
    }
}

#[cfg(test)]
mod perf {
    use super::*;

    /// Unas 100 páginas por bloques: teclear rehace un bloque, no el documento.
    #[test]
    fn hundred_pages_by_blocks() {
        let page = "## Sección\n\nTexto con **negrita**, *cursiva*, `código` y [enlace](https://x.mx).\n\n- uno\n- [ ] dos\n  - tres\n\n> cita\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```rust\nfn f() {}\n```\n\n";
        let mut text = page.repeat(100 * 15);
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))),
            ..Default::default()
        };
        let id = Id::unique("perf-blocks");
        let frame = |text: &mut String| {
            let t = std::time::Instant::now();
            let mut out = ctx.run_ui(input(), |ui| {
                show(ui, id, text, "");
            });
            out.textures_delta.clear();
            t.elapsed().as_secs_f64() * 1000.0
        };
        let first = frame(&mut text);
        let _ = crate::highlight::wait_ready(std::time::Duration::from_secs(20));
        frame(&mut text);
        frame(&mut text);
        let before = crate::highlight::CALLS.with(std::cell::Cell::get);
        let steady = frame(&mut text);
        // Un cuadro sin cambios no vuelve a resaltar nada (la caché del dibujo por bloque).
        let again = crate::highlight::CALLS.with(std::cell::Cell::get) - before;
        assert_eq!(again, 0, "un cuadro estable no resalta");
        // Una tecla: el bloque 10 cambia (como lo haría su campo) y se rehace.
        let t = std::time::Instant::now();
        let mut st = ctx.data_mut(|d| d.remove_temp::<State>(id)).unwrap_or_default();
        if let Some(c) = st.blocks.chunks.get_mut(10) {
            c.content.push('x');
        }
        st.blocks.edited(10, 1);
        text = st.blocks.text();
        st.hash = hash_str(&text);
        ctx.data_mut(|d| d.insert_temp(id, st));
        let op = t.elapsed().as_secs_f64() * 1000.0;
        let typed = frame(&mut text);
        eprintln!(
            "por bloques, {} KB: primer cuadro {first:.1} ms, estable {steady:.1} ms, tecla {op:.1} ms + cuadro {typed:.1} ms",
            text.len() / 1024
        );
        assert!(steady < 1_000.0 && typed < 1_000.0);
    }

    struct Instant;

    impl crate::DiagramRenderer for Instant {
        fn accepts(&self, block: &str) -> bool {
            block.starts_with("```mermaid")
        }
        fn key(&self) -> u64 {
            1
        }
        fn render(&self, _block: &str, _scale: f32) -> Result<crate::DiagramImage, String> {
            Ok(crate::DiagramImage {
                width: 300,
                height: 120,
                rgba: vec![200; 300 * 120 * 4],
                points: [300.0, 120.0],
                hotspots: Vec::new(),
            })
        }
    }

    /// S1.22: 100 páginas con 20 diagramas y el corrector: < 8 ms por cuadro al teclear
    /// (`cargo test --release -p iure-doc-ui hundred_pages_with_diagrams -- --nocapture`).
    #[test]
    fn hundred_pages_with_diagrams() {
        let page = "## Sección\n\nTexto con **negrita**, *cursiva*, `código` y [enlace](https://x.mx).\n\n- uno\n- [ ] dos\n  - tres\n\n> cita\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n";
        let diagram = "```mermaid\ngraph LR; A --> B\n```\n\n";
        let mut text = String::new();
        for k in 0..1500 {
            text.push_str(page);
            if k % 75 == 0 {
                text.push_str(diagram);
            }
        }
        let dir = std::env::temp_dir().join(format!("iure-doc-perf-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("es_MX.aff"), "SET UTF-8\n");
        let _ = std::fs::write(dir.join("es_MX.dic"), "3\ntexto\ncon\nuno\n");
        let speller = crate::Speller::new(&["es"], vec![dir.clone()], None);
        let hooks = Hooks { diagrams: Some(Arc::new(Instant)), spell: Some(speller), ..Default::default() };
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))),
            ..Default::default()
        };
        let id = Id::unique("perf-diagrams");
        let frame = |text: &mut String| {
            let t = std::time::Instant::now();
            let mut out = ctx.run_ui(input(), |ui| {
                show_hooks(ui, id, text, "", hooks.clone());
            });
            out.textures_delta.clear();
            t.elapsed().as_secs_f64() * 1000.0
        };
        let _ = crate::highlight::wait_ready(std::time::Duration::from_secs(20));
        // Los diagramas y los diccionarios llegan de otros hilos: unos cuadros para que lleguen.
        for _ in 0..20 {
            frame(&mut text);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let steady = frame(&mut text);
        let mut worst = 0.0f64;
        for k in 0..20 {
            let t = std::time::Instant::now();
            let mut st = ctx.data_mut(|d| d.remove_temp::<State>(id)).unwrap_or_default();
            if let Some(c) = st.blocks.chunks.get_mut(2) {
                c.content.push(if k % 2 == 0 { 'x' } else { ' ' });
            }
            st.blocks.edited(2, 1);
            text = st.blocks.text();
            st.hash = hash_str(&text);
            ctx.data_mut(|d| d.insert_temp(id, st));
            let op = t.elapsed().as_secs_f64() * 1000.0;
            worst = worst.max(op + frame(&mut text));
        }
        let diagrams = text.matches("```mermaid").count();
        eprintln!(
            "100 páginas ({} KB) con {diagrams} diagramas y corrector: estable {steady:.1} ms, peor tecla {worst:.1} ms",
            text.len() / 1024
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(diagrams >= 20);
        assert!(worst < 1_000.0, "{worst} ms");
    }
}
