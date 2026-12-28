//! UX-37: WYSIWYG puro. Las marcas en línea (`**`, `*`, `~~`, comillas, la sintaxis de un enlace,
//! el `## ` de un título) **nunca** se ven al editar: ni al escribir ni al parar el cursor en su
//! línea. El texto sigue siendo Markdown; aquí está la lógica (pura, en bytes) que hace que no se
//! note:
//!
//! - el cursor no descansa dentro de un tramo de marcas ocultas y cada flecha avanza una letra
//!   visible ([`Marks::moved`]);
//! - Retroceso y Suprimir borran la letra visible de al lado, nunca media marca; lo que se queda
//!   sin texto pierde sus marcas, y Retroceso al principio de un título lo vuelve párrafo
//!   ([`Marks::backspace`], [`Marks::delete`], [`Marks::remove`]);
//! - Intro dentro de una negrita o un enlace lo cierra y lo vuelve a abrir en la línea nueva
//!   ([`Marks::enter`]);
//! - un espacio al borde de una negrita va fuera de ella, para que no deje de serlo
//!   ([`Marks::space`], [`hop_back`]).

use std::ops::Range;

use iure_doc::edit;

/// Qué marca un par de marcas en línea.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `## ` (sin cierre).
    Heading,
    /// Negrita, cursiva, tachado: dejan de serlo con un espacio pegado a la marca.
    Emph,
    /// Código en línea.
    Code,
    /// `[texto](dirección)`.
    Link,
    /// `[[nota|alias]]`.
    Wiki,
    /// `<span style="color: …">` y `<mark>`.
    Paint,
    /// La barra de un escape (`\<`, `\*`): «rodea» el carácter que escapa (sin cierre).
    Escape,
}

/// Un par de marcas ocultas y lo que rodean (bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub open: Range<usize>,
    pub close: Range<usize>,
    pub kind: Kind,
}

/// Marcas ocultas seguidas: en pantalla, un solo punto.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stretch {
    pub start: usize,
    pub end: usize,
    /// Dónde descansa el cursor al llegar.
    pub home: usize,
    /// Fin de las marcas de cierre: ahí se está fuera de lo que cierra y de lo que abre.
    pub gap: usize,
    pub heading: bool,
    /// Dónde empieza su primera barra de escape (`usize::MAX`: ninguna): el cursor no descansa
    /// entre la barra y lo que escapa.
    pub escape: usize,
}

/// Un enlace `[texto](dirección)` bajo el cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkRef {
    pub whole: Range<usize>,
    pub label: Range<usize>,
    pub url: Range<usize>,
}

/// Qué hacer con Retroceso o Suprimir.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Guard {
    /// Nada especial: lo hace el campo.
    Pass,
    /// La tecla no hace nada (y no debe llegar al campo: borraría una marca).
    Eat,
    /// El texto nuevo y el cursor (byte).
    Edit(String, usize),
}

/// Un formato en línea para [`Marks::restyle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Style<'a> {
    /// `**`, `*`, `~~`, `` ` ``: se pone, o se quita si todo lo tiene.
    Mark(&'a str),
    /// Color del texto o resaltado (`#RRGGBB`; `None` lo quita).
    Paint(edit::Paint, Option<&'a str>),
}

/// Las marcas ocultas de un texto.
#[derive(Clone, Debug, Default)]
pub(crate) struct Marks {
    pub spans: Vec<Span>,
    pub stretches: Vec<Stretch>,
}

fn prev_char(text: &str, at: usize) -> usize {
    text.get(..at).and_then(|t| t.chars().next_back()).map_or(at, |c| at.saturating_sub(c.len_utf8()))
}

fn next_char(text: &str, at: usize) -> usize {
    text.get(at..).and_then(|t| t.chars().next()).map_or(at, |c| at + c.len_utf8())
}

/// ¿Lo que hay entre el principio de la línea y `at` es solo sangría, `>` o la marca de una lista?
fn line_leading(text: &str, at: usize) -> bool {
    let ls = text.get(..at).and_then(|t| t.rfind('\n')).map_or(0, |i| i + 1);
    let seg = text.get(ls..at).unwrap_or("");
    let rest = seg.trim_start_matches([' ', '\t', '>']);
    if rest.is_empty() {
        return true;
    }
    let from = ls + (seg.len() - rest.len());
    let line = text.get(from..).and_then(|t| t.lines().next()).unwrap_or("");
    edit::prefix(line).is_some_and(|p| p.len == rest.len())
}

impl Marks {
    /// Con los pares que da el analizador del editor (los que no caben en el texto se descartan).
    pub fn new(text: &str, spans: Vec<Span>) -> Self {
        let ok = |r: &Range<usize>| {
            r.start <= r.end && r.end <= text.len() && text.is_char_boundary(r.start) && text.is_char_boundary(r.end)
        };
        let spans: Vec<Span> = spans
            .into_iter()
            .filter(|s| ok(&s.open) && ok(&s.close) && s.open.end <= s.close.start && !s.open.is_empty())
            .take(20_000)
            .collect();
        // (tramo, ¿cierre?, tipo), en orden.
        let mut marks: Vec<(Range<usize>, bool, Kind)> = Vec::with_capacity(spans.len() * 2);
        for s in &spans {
            marks.push((s.open.clone(), false, s.kind));
            if !s.close.is_empty() {
                marks.push((s.close.clone(), true, s.kind));
            }
        }
        marks.sort_by_key(|m| (m.0.start, m.0.end));
        let mut stretches: Vec<Stretch> = Vec::new();
        // Del tramo en curso: fin del último cierre, fin del último cierre de enlace, ¿hay cierres?
        let mut link_end: Option<usize> = None;
        let mut closes = false;
        for (r, close, kind) in marks {
            let joined = stretches.last().is_some_and(|s| r.start <= s.end);
            if !joined {
                if let Some(s) = stretches.last_mut() {
                    s.home = Self::home_of(text, s, link_end, closes);
                }
                stretches.push(Stretch {
                    start: r.start,
                    end: r.end,
                    home: r.start,
                    gap: r.start,
                    heading: false,
                    escape: usize::MAX,
                });
                link_end = None;
                closes = false;
            }
            if let Some(s) = stretches.last_mut() {
                s.end = s.end.max(r.end);
                s.heading |= kind == Kind::Heading;
                if kind == Kind::Escape {
                    s.escape = s.escape.min(r.start);
                }
                if close {
                    closes = true;
                    s.gap = s.gap.max(r.end);
                    if matches!(kind, Kind::Link | Kind::Wiki) {
                        link_end = Some(link_end.map_or(r.end, |e| e.max(r.end)));
                    }
                }
            }
        }
        if let Some(s) = stretches.last_mut() {
            s.home = Self::home_of(text, s, link_end, closes);
        }
        Self { spans, stretches }
    }

    /// Dónde descansa el cursor en un tramo: después del `## ` de un título; fuera de un enlace
    /// que termina ahí (lo que se escriba después no es enlace); dentro de la negrita que termina
    /// ahí (se sigue escribiendo en negrita, como en un procesador de textos); fuera de la que
    /// empieza ahí, salvo al principio de la línea.
    fn home_of(text: &str, s: &Stretch, link_end: Option<usize>, closes: bool) -> usize {
        let home = if s.heading {
            s.end
        } else if let Some(e) = link_end {
            e
        } else if closes || !line_leading(text, s.start) {
            s.start
        } else {
            s.end
        };
        home.min(s.escape)
    }

    /// El tramo que toca `at` (bordes incluidos).
    pub fn touching(&self, at: usize) -> Option<&Stretch> {
        let i = self.stretches.partition_point(|s| s.end < at);
        self.stretches.get(i).filter(|s| s.start <= at)
    }

    fn is_marker(&self, at: usize) -> bool {
        let i = self.stretches.partition_point(|s| s.end <= at);
        self.stretches.get(i).is_some_and(|s| s.start <= at)
    }

    /// A dónde va el cursor que pasó de `prev` a `now` (bytes). `right`: la flecha que lo movió
    /// (`None`: un clic, arriba/abajo, Inicio/Fin). Cada flecha avanza una letra visible: salir de
    /// un tramo lo cruza entero y pasa la letra siguiente.
    pub fn moved(&self, text: &str, prev: Option<usize>, now: usize, right: Option<bool>) -> usize {
        let Some(st) = self.touching(now) else { return now };
        if let (Some(right), Some(prev)) = (right, prev)
            && st.start <= prev
            && prev <= st.end
            && prev != now
        {
            let to = if right {
                if st.end >= text.len() {
                    return st.end;
                }
                next_char(text, st.end)
            } else {
                if st.start == 0 {
                    return st.home;
                }
                prev_char(text, st.start)
            };
            return self.touching(to).map_or(to, |s| s.home);
        }
        st.home
    }

    /// ¿`at` está, en pantalla, al principio del texto? `Some(true)` si lo primero es un título.
    pub fn at_start(&self, at: usize) -> Option<bool> {
        if at == 0 {
            return Some(self.touching(0).is_some_and(|s| s.heading));
        }
        self.touching(at).filter(|s| s.start == 0).map(|s| s.heading)
    }

    /// ¿`at` está, en pantalla, al final del texto?
    pub fn at_end(&self, text: &str, at: usize) -> bool {
        at >= text.len() || self.touching(at).is_some_and(|s| s.end >= text.len())
    }

    /// Pone o quita un formato en línea (`what`) a lo que se ve de `[a, b)`, como un procesador de
    /// textos: cada línea lleva sus propias marcas (Markdown no las deja cruzar párrafos), sin tocar
    /// viñetas, títulos ni espacios de los bordes; quitarlo a una parte de una negrita deja el resto
    /// en negrita, y ponerlo a algo que ya la tiene en parte la extiende. `None`: nada que cambiar.
    pub fn restyle(&self, text: &str, a: usize, b: usize, what: &Style) -> Option<(String, usize, usize)> {
        if a >= b || b > text.len() || !text.is_char_boundary(a) || !text.is_char_boundary(b) {
            return None;
        }
        let same = |s: &Span| {
            let open = text.get(s.open.clone()).unwrap_or("");
            match (what, s.kind) {
                (Style::Mark(m), Kind::Emph) => {
                    open == *m || (*m == "**" && open == "__") || (*m == "*" && open == "_")
                }
                (Style::Mark(m), Kind::Code) => m.starts_with('`'),
                (Style::Paint(k, _), Kind::Paint) => {
                    open.to_ascii_lowercase().starts_with("<mark") == (*k == edit::Paint::Highlight)
                }
                _ => false,
            }
        };
        // Los trozos con texto de `[a, b)`, uno por línea.
        let pieces = |a: usize, b: usize| -> Vec<Range<usize>> {
            let mut out = Vec::new();
            let mut ls = text.get(..a).and_then(|t| t.rfind('\n')).map_or(0, |i| i + 1);
            while ls < b {
                let line = text.get(ls..).and_then(|t| t.split('\n').next()).unwrap_or("");
                let mut s = a.max(ls + edit::body_start(line));
                let mut e = b.min(ls + line.len());
                // Las marcas y los espacios de los bordes, fuera.
                loop {
                    let (s0, e0) = (s, e);
                    if let Some(st) = self.touching(s).filter(|st| st.end > s) {
                        s = st.end;
                    }
                    if let Some(st) = self.touching(e).filter(|st| st.start < e) {
                        e = st.start;
                    }
                    if s >= e {
                        break;
                    }
                    let seg = text.get(s..e).unwrap_or("");
                    s += seg.len() - seg.trim_start().len();
                    e = s.max(e - (seg.len() - seg.trim_end().len()));
                    if (s, e) == (s0, e0) {
                        break;
                    }
                }
                // Una tabla en varias líneas o la marca de un aviso no llevan formato.
                let t = line.get(edit::quote_lead(line)..).unwrap_or("").trim_start();
                let skip = t.starts_with("[!") || (t.starts_with('|') && a < ls);
                if s < e && !skip {
                    out.push(s..e);
                }
                ls += line.len() + 1;
            }
            out
        };
        let mut segs = pieces(a, b);
        if segs.is_empty() {
            return None;
        }
        let touches = |s: &Span, r: &Range<usize>| s.open.end < r.end && s.close.start > r.start;
        let covered = |r: &Range<usize>| {
            text.get(r.clone()).is_some_and(|t| {
                t.char_indices().all(|(k, ch)| {
                    let i = r.start + k;
                    ch.is_whitespace()
                        || self.is_marker(i)
                        || self.spans.iter().any(|s| same(s) && s.open.end <= i && i < s.close.start)
                })
            })
        };
        let remove = match what {
            Style::Mark(_) => segs.iter().all(covered),
            Style::Paint(_, c) => c.is_none(),
        };
        // Un trozo que corta otra marca (media negrita, parte de un código) la toma entera: si no,
        // los pares quedarían cruzados.
        for r in &mut segs {
            for _ in 0..8 {
                let before = r.clone();
                for s in self.spans.iter().filter(|s| !same(s) && !s.close.is_empty()) {
                    if !touches(s, r) {
                        continue;
                    }
                    let inside = s.open.end <= r.start && r.end <= s.close.start;
                    let around = r.start <= s.open.start && s.close.end <= r.end;
                    // Quitar negrita a parte de lo que va, dentro de ella, en otra marca.
                    let split = self.spans.iter().any(|m| {
                        same(m) && touches(m, r) && m.open.end <= s.open.start && s.close.end <= m.close.start
                    });
                    if (inside && (s.kind == Kind::Code || split)) || (!inside && !around) {
                        r.start = r.start.min(s.open.start);
                        r.end = r.end.max(s.close.end);
                    }
                }
                if *r == before {
                    break;
                }
            }
        }
        let hit: Vec<&Span> = self.spans.iter().filter(|s| same(s) && segs.iter().any(|r| touches(s, r))).collect();
        // Los tramos que quedan con marcas: (tramo, apertura, cierre).
        let mut keep: Vec<(Range<usize>, String, String)> = Vec::new();
        let extend = !remove && matches!(what, Style::Mark(_));
        if extend {
            let mut all: Vec<Range<usize>> = segs.clone();
            for s in &hit {
                all.extend(pieces(s.open.end, s.close.start));
            }
            all.sort_by_key(|r| r.start);
            let mut joined: Vec<Range<usize>> = Vec::new();
            for r in all {
                match joined.last_mut() {
                    Some(l) if r.start <= l.end => l.end = l.end.max(r.end),
                    _ => joined.push(r),
                }
            }
            segs = joined;
        } else {
            for s in &hit {
                let (open, close) = (text.get(s.open.clone()).unwrap_or(""), text.get(s.close.clone()).unwrap_or(""));
                let mut from = s.open.end;
                let mut rest: Vec<Range<usize>> = Vec::new();
                for r in segs.iter().filter(|r| touches(s, r)) {
                    if from < r.start {
                        rest.extend(pieces(from, r.start));
                    }
                    from = from.max(r.end);
                }
                if from < s.close.start {
                    rest.extend(pieces(from, s.close.start));
                }
                keep.extend(rest.into_iter().map(|r| (r, open.to_string(), close.to_string())));
            }
        }
        if !remove {
            let (open, close) = match what {
                Style::Mark(m) => (m.to_string(), m.to_string()),
                Style::Paint(k, c) => {
                    let (o, c) = edit::paint_tags(*k, &c.and_then(edit::hex_color)?);
                    (o, c.to_string())
                }
            };
            keep.extend(segs.into_iter().map(|r| (r, open.clone(), close.clone())));
        }
        // Se escriben: fuera las marcas viejas, dentro las nuevas.
        let mut cuts: Vec<Range<usize>> = hit.iter().flat_map(|s| [s.open.clone(), s.close.clone()]).collect();
        cuts.sort_by_key(|r| r.start);
        cuts.dedup();
        // (posición, ¿abre?, marca): en el mismo punto, primero los cierres.
        let mut puts: Vec<(usize, bool, String)> = Vec::new();
        for (r, open, close) in keep {
            puts.push((r.start, true, open));
            puts.push((r.end, false, close));
        }
        puts.sort_by_key(|p| (p.0, p.1));
        let mut out = String::with_capacity(text.len() + 32);
        let (mut na, mut nb) = (None, None);
        let mut puts = puts.into_iter().peekable();
        let mut cut = cuts.into_iter().peekable();
        for (i, ch) in text.char_indices().chain(std::iter::once((text.len(), '\0'))) {
            while let Some((_, opens, m)) = puts.next_if(|p| p.0 <= i) {
                // La selección queda por dentro de las marcas.
                if !opens && i >= b && nb.is_none() {
                    nb = Some(out.len());
                }
                out.push_str(&m);
            }
            while cut.next_if(|c| c.end <= i).is_some() {}
            let gone = cut.peek().is_some_and(|c| c.contains(&i));
            if !gone && i >= a && na.is_none() {
                na = Some(out.len());
            }
            if i >= b && nb.is_none() {
                nb = Some(out.len());
            }
            if i < text.len() && !gone {
                out.push(ch);
            }
        }
        let na = na.unwrap_or(out.len());
        let nb = nb.unwrap_or(out.len()).max(na);
        (out != text).then_some((out, na, nb))
    }

    /// ¿Queda algo que se vea dentro de `sp` al borrar `[a, b)`?
    fn visible_left(&self, text: &str, sp: &Span, a: usize, b: usize) -> bool {
        let content = sp.open.end..sp.close.start;
        text.get(content.clone()).is_some_and(|t| {
            t.char_indices().any(|(k, ch)| {
                let i = content.start + k;
                (i < a || i >= b) && !ch.is_whitespace() && !self.is_marker(i)
            })
        })
    }

    /// Borra lo que se ve de `[a, b)` sin dejar marcas sueltas: una marca cuyo par queda fuera se
    /// conserva, y lo que se queda sin texto pierde las suyas. `None` si es un borrado normal (lo
    /// hace el campo). Devuelve el texto y `caret` (byte) después.
    pub fn remove(&self, text: &str, a: usize, b: usize, caret: usize) -> Option<(String, usize)> {
        if a >= b || b > text.len() || !text.is_char_boundary(a) || !text.is_char_boundary(b) {
            return None;
        }
        let inside = |r: &Range<usize>| r.start >= a && r.end <= b;
        let hits = |r: &Range<usize>| !r.is_empty() && r.start < b && r.end > a;
        let mut keep: Vec<Range<usize>> = Vec::new();
        let mut doom: Vec<Range<usize>> = Vec::new();
        // Negritas (cursivas, tachados) que el borrado toca y siguen: si les queda un espacio
        // pegado a la marca, se saca fuera.
        let mut alive: Vec<&Span> = Vec::new();
        for sp in &self.spans {
            if sp.kind == Kind::Heading {
                if hits(&sp.open) && !inside(&sp.open) {
                    keep.push(sp.open.clone());
                }
                continue;
            }
            if inside(&sp.open) && inside(&sp.close) {
                continue;
            }
            // Solo los pares que el borrado toca (sus marcas o su contenido).
            if !(sp.open.start < b && sp.close.end > a) {
                continue;
            }
            if self.visible_left(text, sp, a, b) {
                if sp.kind == Kind::Emph && alive.len() < 64 {
                    alive.push(sp);
                }
                if hits(&sp.open) {
                    keep.push(sp.open.clone());
                }
                if hits(&sp.close) {
                    keep.push(sp.close.clone());
                }
            } else {
                doom.push(sp.open.clone());
                doom.push(sp.close.clone());
            }
        }
        // Dos negritas que quedan pegadas (se borró lo que las separaba) se hacen una: sin esto
        // `**a****b**` deja de ser negrita.
        self.merge_pairs(text, a, b, &mut doom);
        // Un borrado normal que deja un espacio pegado por dentro a una marca tampoco lo es.
        let edge_space = alive.iter().any(|sp| {
            (sp.open.end == a && text.get(b..).is_some_and(|t| t.starts_with(' ')))
                || (sp.close.start == b && text.get(..a).is_some_and(|t| t.ends_with(' ')))
        });
        if keep.is_empty() && doom.is_empty() && !edge_space {
            return None;
        }
        let lo = doom.iter().chain(&keep).map(|r| r.start).fold(a, usize::min);
        let hi = doom.iter().chain(&keep).map(|r| r.end).fold(b, usize::max).min(text.len());
        let mut gone = vec![false; hi.saturating_sub(lo)];
        let mut paint = |r: &Range<usize>, v: bool| {
            for i in r.start.max(lo)..r.end.min(hi) {
                if let Some(x) = gone.get_mut(i - lo) {
                    *x = v;
                }
            }
        };
        paint(&(a..b), true);
        for r in &keep {
            paint(r, false);
        }
        for r in &doom {
            paint(r, true);
        }
        let mut out = String::with_capacity(text.len());
        out.push_str(text.get(..lo)?);
        let mut new_caret = caret.min(lo);
        for (k, ch) in text.get(lo..hi)?.char_indices() {
            let i = lo + k;
            if !gone.get(k).copied().unwrap_or(false) {
                out.push(ch);
                if i < caret {
                    new_caret += ch.len_utf8();
                }
            }
        }
        let kept_window = out.len() - lo;
        out.push_str(text.get(hi..)?);
        if caret > hi {
            new_caret = lo + kept_window + (caret - hi);
        }
        // Dónde queda un byte del texto de antes.
        let place = |i: usize| -> usize {
            if i <= lo {
                i
            } else if i >= hi {
                lo + kept_window + (i - hi)
            } else {
                i - gone.get(..i - lo).map_or(0, |g| g.iter().filter(|x| **x).count())
            }
        };
        // Espacios pegados por dentro a una marca: fuera (de dentro hacia fuera, para que las
        // marcas anidadas salten juntas).
        alive.retain(|sp| !doom.contains(&sp.open));
        alive.sort_by_key(|sp| std::cmp::Reverse(sp.open.start));
        for sp in &alive {
            let (os, oe) = (place(sp.open.start), place(sp.open.end));
            let n = out.get(oe..).map_or(0, |t| t.len() - t.trim_start_matches(' ').len());
            if n > 0 && oe - os == sp.open.len() {
                let mark = out.get(os..oe)?.to_string();
                out.replace_range(os..oe + n, &format!("{}{mark}", " ".repeat(n)));
                if (os..=oe + n).contains(&new_caret) {
                    new_caret = oe + n;
                }
            }
        }
        alive.sort_by_key(|sp| sp.close.end);
        for sp in &alive {
            let (cs, ce) = (place(sp.close.start), place(sp.close.end));
            let n = out.get(..cs).map_or(0, |t| t.len() - t.trim_end_matches(' ').len());
            if n > 0 && ce - cs == sp.close.len() {
                let mark = out.get(cs..ce)?.to_string();
                out.replace_range(cs - n..ce, &format!("{mark}{}", " ".repeat(n)));
                if (cs - n..=ce).contains(&new_caret) {
                    new_caret = ce;
                }
            }
        }
        let new_caret = new_caret.min(out.len());
        Some((out, new_caret))
    }

    /// Si al borrar `[a, b)` un cierre queda pegado a una apertura igual, se quitan los dos.
    fn merge_pairs(&self, text: &str, a: usize, b: usize, doom: &mut Vec<Range<usize>>) {
        let (Some(left), Some(right)) = (self.touching(a), self.touching(b)) else { return };
        // El tramo derecho empieza donde termina el borrado, o dentro de él (el `## ` de un título
        // que se va con el salto de línea).
        if left.end != a || right.start < a || right.start > b || right.end < b {
            return;
        }
        // Lo que se borra entre los dos, sin marcas.
        if (a..right.start).any(|i| self.is_marker(i)) {
            return;
        }
        let emph = |r: &Range<usize>, close: bool| {
            // También el código en línea: dos seguidos (`` `a``b` ``) dejan de serlo.
            self.spans
                .iter()
                .any(|s| matches!(s.kind, Kind::Emph | Kind::Code) && if close { &s.close == r } else { &s.open == r })
        };
        // Cierres del tramo izquierdo de fuera hacia dentro (de derecha a izquierda) y aperturas del
        // derecho de fuera hacia dentro (de izquierda a derecha).
        let mut closes: Vec<Range<usize>> = self
            .spans
            .iter()
            .filter(|s| !s.close.is_empty() && s.close.start >= left.start && s.close.end <= left.end)
            .map(|s| s.close.clone())
            .collect();
        closes.sort_by_key(|r| std::cmp::Reverse(r.start));
        let mut opens: Vec<Range<usize>> = self
            .spans
            .iter()
            .filter(|s| s.open.start >= b && s.open.end <= right.end)
            .map(|s| s.open.clone())
            .collect();
        opens.sort_by_key(|r| r.start);
        let (mut want_c, mut want_o) = (left.end, b);
        for (c, o) in closes.iter().zip(&opens) {
            if c.end != want_c
                || o.start != want_o
                || !emph(c, true)
                || !emph(o, false)
                || text.get(c.clone()) != text.get(o.clone())
            {
                break;
            }
            if doom.contains(c) || doom.contains(o) {
                break;
            }
            doom.push(c.clone());
            doom.push(o.clone());
            want_c = c.start;
            want_o = o.end;
        }
    }

    /// El `## ` de título del tramo `st`.
    fn heading_of(&self, st: &Stretch) -> Option<&Span> {
        self.spans.iter().find(|s| s.kind == Kind::Heading && s.open.start >= st.start && s.open.end <= st.end)
    }

    /// Retroceso con el cursor en `at` (sin selección).
    pub fn backspace(&self, text: &str, at: usize) -> Guard {
        let st = self.touching(at);
        if let Some(st) = st
            && st.heading
            && let Some(h) = self.heading_of(st)
            && at >= h.open.end
        {
            // Al principio de un título: vuelve a ser párrafo.
            let mut out = String::with_capacity(text.len());
            out.push_str(text.get(..h.open.start).unwrap_or(""));
            out.push_str(text.get(h.open.end..).unwrap_or(""));
            return Guard::Edit(out, at - h.open.len());
        }
        let eff = st.map_or(at, |s| s.start);
        if eff == 0 {
            return if at == 0 { Guard::Pass } else { Guard::Eat };
        }
        let p = prev_char(text, eff);
        match self.remove(text, p, eff, at) {
            Some((t, c)) => Guard::Edit(t, c),
            None if eff == at => Guard::Pass,
            None => {
                let mut out = String::with_capacity(text.len());
                out.push_str(text.get(..p).unwrap_or(""));
                out.push_str(text.get(eff..).unwrap_or(""));
                Guard::Edit(out, at - (eff - p))
            }
        }
    }

    /// Suprimir con el cursor en `at` (sin selección).
    pub fn delete(&self, text: &str, at: usize) -> Guard {
        let eff = self.touching(at).map_or(at, |s| s.end);
        if eff >= text.len() {
            return if eff == at { Guard::Pass } else { Guard::Eat };
        }
        let n = next_char(text, eff);
        // Un salto de línea antes de un título: se lleva también su `## ` (si no, quedaría a la
        // vista en medio del renglón).
        let mut b = n;
        if text.get(eff..n) == Some("\n")
            && let Some(st) = self.touching(n).filter(|s| s.heading && s.start == n)
            && let Some(h) = self.heading_of(st)
        {
            b = h.open.end;
        }
        match self.remove(text, eff, b, at) {
            Some((t, c)) => Guard::Edit(t, c),
            None if eff == at && b == n => Guard::Pass,
            None => {
                let mut out = String::with_capacity(text.len());
                out.push_str(text.get(..eff).unwrap_or(""));
                out.push_str(text.get(b..).unwrap_or(""));
                Guard::Edit(out, at)
            }
        }
    }

    /// Antes de Intro con el cursor en `at`: lo que esté abierto ahí (negrita, enlace…) se cierra
    /// antes del cursor y se vuelve a abrir después, y al borde de unas marcas el cursor sale de
    /// ellas. Devuelve el texto y el cursor (byte) donde va el salto de línea.
    pub fn enter(&self, text: &str, at: usize) -> Option<(String, usize)> {
        let q = match self.touching(at) {
            Some(st) if st.heading => self.heading_of(st).map_or(st.start, |h| h.open.start),
            Some(st) => st.gap,
            None => at,
        };
        let mut inside: Vec<&Span> = self
            .spans
            .iter()
            .filter(|s| s.kind != Kind::Heading && !s.close.is_empty() && s.open.end < q && q < s.close.start)
            .take(16)
            .collect();
        if inside.is_empty() {
            return (q != at).then(|| (text.to_string(), q));
        }
        inside.sort_by_key(|s| s.open.start);
        // Los espacios junto al corte quedan fuera de las marcas (dentro, pegados a ellas, la
        // negrita dejaría de serlo).
        let (left, right) = (text.get(..q)?, text.get(q..)?);
        let (l, r) = (left.trim_end_matches(' '), right.trim_start_matches(' '));
        let mut out = String::with_capacity(text.len() + 32);
        out.push_str(l);
        for s in inside.iter().rev() {
            out.push_str(text.get(s.close.clone())?);
        }
        out.push_str(left.get(l.len()..)?);
        let caret = out.len();
        out.push_str(right.get(..right.len() - r.len())?);
        for s in &inside {
            out.push_str(text.get(s.open.clone())?);
        }
        out.push_str(r);
        Some((out, caret))
    }

    /// Un espacio con el cursor en `at`, pegado por dentro a una marca de negrita, cursiva o
    /// tachado: va fuera (en `.0`), porque dentro la marca dejaría de valer. Con `.1`, las marcas
    /// `[at, gap)` que saltó: si después se sigue escribiendo, el espacio vuelve dentro
    /// ([`hop_back`]) y la negrita continúa.
    pub fn space(&self, at: usize) -> Option<(usize, Option<(usize, usize)>)> {
        let st = self.touching(at)?;
        let emph_close = self
            .spans
            .iter()
            .any(|s| s.kind == Kind::Emph && s.close.start >= at && s.close.end <= st.end && !s.close.is_empty());
        if emph_close && at < st.gap {
            return Some((st.gap, Some((at, st.gap))));
        }
        let emph_open = self.spans.iter().any(|s| s.kind == Kind::Emph && s.open.start >= st.start && s.open.end <= at);
        (emph_open && at > st.gap).then_some((st.gap, None))
    }

    /// ¿El cursor en `at` está justo antes del cierre de un par cuya marca es `mark`? Devuelve
    /// dónde queda fuera de él.
    pub fn exit_of(&self, text: &str, at: usize, mark: &str) -> Option<usize> {
        let st = self.touching(at)?;
        self.spans
            .iter()
            .any(|s| {
                !s.close.is_empty()
                    && s.close.start >= at
                    && s.close.end <= st.end
                    && text.get(s.close.clone()) == Some(mark)
            })
            .then_some(st.gap)
            .filter(|g| *g > at)
    }

    /// ¿`at` está dentro de un par cuya marca es `mark`?
    pub fn inside_mark(&self, text: &str, at: usize, mark: &str) -> bool {
        self.spans.iter().any(|s| {
            !s.close.is_empty() && s.open.end <= at && at <= s.close.start && text.get(s.open.clone()) == Some(mark)
        })
    }

    /// El enlace `[texto](dirección)` que toca `at`.
    pub fn link_at(&self, text: &str, at: usize) -> Option<LinkRef> {
        self.spans
            .iter()
            .filter(|s| s.kind == Kind::Link && s.open.start <= at && at <= s.close.end)
            .filter(|s| text.get(s.close.clone()).is_some_and(|c| c.starts_with("](") && c.ends_with(')')))
            .min_by_key(|s| s.close.end - s.open.start)
            .map(|s| LinkRef {
                whole: s.open.start..s.close.end,
                label: s.open.end..s.close.start,
                url: s.close.start + 2..s.close.end - 1,
            })
    }
}

/// Tras un espacio que salió de una negrita ([`Marks::space`]): si se sigue escribiendo en `caret`,
/// los espacios `[gap, caret)` vuelven dentro, antes de las marcas `[at, gap)`. Devuelve el texto
/// y el cursor (byte), ya dentro.
pub(crate) fn hop_back(text: &str, at: usize, gap: usize, caret: usize) -> Option<(String, usize)> {
    let marks = text.get(at..gap)?;
    let spaces = text.get(gap..caret)?;
    if marks.is_empty() || spaces.is_empty() || !spaces.chars().all(|c| c == ' ') {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    out.push_str(text.get(..at)?);
    out.push_str(spaces);
    out.push_str(marks);
    out.push_str(text.get(caret..)?);
    Some((out, at + spaces.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn marks(text: &str) -> Marks {
        crate::marks(text)
    }

    /// Lo que se ve: el texto sin las marcas ocultas.
    fn visible(text: &str) -> String {
        let m = marks(text);
        text.char_indices().filter(|(i, _)| !m.is_marker(*i)).map(|(_, c)| c).collect()
    }

    #[test]
    fn the_cursor_rests_where_a_word_processor_would() {
        // Dentro de la negrita que termina; fuera de la que empieza (salvo al principio).
        let t = "uno **dos** tres";
        let m = marks(t);
        assert_eq!(m.touching(4).map(|s| (s.start, s.end, s.home)), Some((4, 6, 4)));
        assert_eq!(m.touching(10).map(|s| (s.start, s.end, s.home)), Some((9, 11, 9)));
        assert_eq!(marks("**dos** tres").touching(1).map(|s| s.home), Some(2), "al principio: dentro");
        assert_eq!(marks("- **dos**").touching(2).map(|s| s.home), Some(4), "tras la viñeta: dentro");
        // Título: siempre después de `## `.
        assert_eq!(marks("## Título").touching(0).map(|s| s.home), Some(3));
        // Enlace: fuera al terminar.
        let l = "ver [aquí](https://x.mx) ya";
        assert_eq!(marks(l).touching(10).map(|s| s.home), l.find(" ya"));
    }

    #[test]
    fn each_arrow_moves_one_visible_letter() {
        let t = "a**b**c";
        let m = marks(t);
        // Derecha desde 0: 1 (antes de la negrita), luego cruza `**` y la b.
        assert_eq!(m.moved(t, Some(0), 1, Some(true)), 1);
        assert_eq!(m.moved(t, Some(1), 2, Some(true)), 4);
        assert_eq!(m.moved(t, Some(4), 5, Some(true)), 7);
        // Izquierda desde el final: 6 → dentro, al final de la negrita; luego antes de la b.
        assert_eq!(m.moved(t, Some(7), 6, Some(false)), 4);
        assert_eq!(m.moved(t, Some(4), 3, Some(false)), 1);
        assert_eq!(m.moved(t, Some(1), 0, Some(false)), 0);
        // Un clic en medio de las marcas: a su sitio.
        assert_eq!(m.moved(t, None, 5, None), 4);
        // En un título no se puede quedar antes de `## `.
        let h = "## Hola";
        assert_eq!(marks(h).moved(h, Some(5), 0, None), 3);
        assert_eq!(marks(h).moved(h, Some(3), 2, Some(false)), 3);
    }

    #[test]
    fn backspace_never_breaks_a_mark() {
        // Después de la negrita: borra su última letra, no un asterisco.
        assert_eq!(marks("**hola** x").backspace("**hola** x", 8), Guard::Edit("**hol** x".into(), 7));
        // La última letra: se van también las marcas.
        assert_eq!(marks("a **b** c").backspace("a **b** c", 5), Guard::Edit("a  c".into(), 2));
        // Al principio de un título: párrafo.
        assert_eq!(marks("## Hola").backspace("## Hola", 3), Guard::Edit("Hola".into(), 0));
        // Regresión (dueño 2026-12-11): un espacio entre los `##` armaba un caos; ahora el cursor
        // no llega ahí y borrar no deja un `#` suelto.
        assert_eq!(marks("## Hola").backspace("## Hola", 1), Guard::Eat);
        // Enlace: borrar su texto se lleva la dirección.
        let l = "ver [a](https://x.mx) ya";
        assert_eq!(marks(l).backspace(l, 21), Guard::Edit("ver  ya".into(), 4));
        // Texto normal: lo hace el campo.
        assert_eq!(marks("hola").backspace("hola", 2), Guard::Pass);
    }

    #[test]
    fn delete_never_breaks_a_mark() {
        assert_eq!(marks("x **hola**").delete("x **hola**", 2), Guard::Edit("x **ola**".into(), 2));
        assert_eq!(marks("**hola** x").delete("**hola** x", 6), Guard::Edit("**hola**x".into(), 6));
        // El salto antes de un título se lleva su `## `.
        assert_eq!(marks("uno\n## dos").delete("uno\n## dos", 3), Guard::Edit("unodos".into(), 3));
        assert_eq!(marks("**a**").delete("**a**", 3), Guard::Eat);
    }

    #[test]
    fn a_space_left_at_the_edge_moves_outside() {
        // Borrar la primera palabra de una negrita: el espacio que queda sale de ella.
        assert_eq!(marks("**a b**").delete("**a b**", 2), Guard::Edit(" **b**".into(), 3));
        assert_eq!(marks("**a b**").backspace("**a b**", 5), Guard::Edit("**a** ".into(), 6));
        // Con una cursiva dentro, las dos marcas saltan juntas.
        assert_eq!(marks("***a b***").delete("***a b***", 3), Guard::Edit(" ***b***".into(), 4));
    }

    /// Regresión (dueño 2026-12-11): al responder, el texto citado salía lleno de `\` (los
    /// escapes de `<correo@…>`). La barra es una marca más: no se ve, el cursor la salta y al
    /// borrar lo que escapa se va con él.
    #[test]
    fn escapes_are_hidden_marks() {
        let t = "Juan \\<j@x.mx\\> dijo";
        assert_eq!(visible(t), "Juan <j@x.mx> dijo");
        let m = marks(t);
        // Derecha desde antes de la barra: pasa el `<` de un paso.
        assert_eq!(m.moved(t, Some(5), 6, Some(true)), 7);
        // Un clic entre la barra y el `<`: antes de la barra.
        assert_eq!(m.moved(t, None, 6, None), 5);
        // Retroceso tras el `<` y Suprimir antes: se va con su barra.
        assert_eq!(m.backspace(t, 7), Guard::Edit("Juan j@x.mx\\> dijo".into(), 5));
        assert_eq!(m.delete(t, 5), Guard::Edit("Juan j@x.mx\\> dijo".into(), 5));
        // Una barra que no escapa nada se ve.
        assert_eq!(visible("C:\\carpeta y a\\b"), "C:\\carpeta y a\\b");
        // Dentro de código no es escape.
        assert_eq!(visible("`a\\<b`"), "a\\<b");
    }

    #[test]
    fn joining_two_bolds_makes_one() {
        let t = "**a** **b**";
        assert_eq!(marks(t).backspace(t, 6), Guard::Edit("**ab**".into(), 3));
        assert_eq!(visible("**ab**"), "ab");
        // También al unir con un título que empieza en negrita.
        let h = "**a**\n## **b**";
        assert_eq!(marks(h).delete(h, 3), Guard::Edit("**ab**".into(), 3));
    }

    #[test]
    fn deleting_a_selection_keeps_the_pairs_whole() {
        // Media negrita y lo de después: el cierre se queda.
        let t = "**hola** mundo";
        assert_eq!(marks(t).remove(t, 4, 11, 4), Some(("**ho**ndo".into(), 4)));
        // Toda la negrita por dentro: sin marcas.
        assert_eq!(marks(t).remove(t, 2, 6, 2), Some((" mundo".into(), 0)));
        // Un borrado sin marcas de por medio: normal.
        assert_eq!(marks(t).remove(t, 9, 11, 9), None);
    }

    #[test]
    fn enter_closes_and_reopens_what_is_open() {
        let t = "**hola mundo**";
        assert_eq!(marks(t).enter(t, 6), Some(("**hola** **mundo**".into(), 8)));
        // Al final de la negrita: el salto va fuera.
        assert_eq!(marks(t).enter(t, 12), Some((t.to_string(), 14)));
        // En un enlace: dos enlaces.
        let l = "[uno dos](u)";
        assert_eq!(marks(l).enter(l, 4), Some(("[uno](u) [dos](u)".into(), 8)));
        // Al principio de un título: el salto va antes de `## `.
        assert_eq!(marks("## Hola").enter("## Hola", 3), Some(("## Hola".into(), 0)));
        assert_eq!(marks("hola").enter("hola", 2), None);
    }

    #[test]
    fn a_space_at_the_edge_goes_outside_and_comes_back() {
        let t = "**hola**";
        let m = marks(t);
        assert_eq!(m.space(6), Some((8, Some((6, 8)))));
        // Con el espacio ya fuera, se sigue escribiendo: vuelve dentro.
        assert_eq!(hop_back("**hola** ", 6, 8, 9), Some(("**hola **".into(), 7)));
        assert_eq!(m.space(2), Some((0, None)), "al principio: antes de las marcas");
        assert_eq!(m.space(4), None);
    }

    /// Lo que se ve, con lo elegido entre `[` y `]`.
    fn styled(t: &str, what: Style) -> String {
        let a = t.find('⟦').unwrap();
        let t = t.replacen('⟦', "", 1);
        let b = t.find('⟧').unwrap();
        let t = t.replacen('⟧', "", 1);
        match marks(&t).restyle(&t, a, b, &what) {
            Some((mut o, a, b)) => {
                o.insert(b, '⟧');
                o.insert(a, '⟦');
                o
            }
            None => "=".into(),
        }
    }

    /// Regresión (dueño 2026-12-28): la barra de formato sobre varios párrafos o sobre parte de una
    /// negrita dejaba marcas cruzadas a la vista.
    #[test]
    fn restyling_works_like_a_word_processor() {
        let b = Style::Mark("**");
        assert_eq!(styled("a ⟦uno⟧ b", b), "a **⟦uno⟧** b");
        assert_eq!(styled("a **⟦uno⟧** b", b), "a ⟦uno⟧ b");
        assert_eq!(styled("a ⟦**uno**⟧ b", b), "a ⟦uno⟧ b");
        assert_eq!(styled("a ⟦uno ⟧b", b), "a **⟦uno** ⟧b", "el espacio, fuera");
        assert_eq!(styled("⟦uno\n\n- dos\n# tres⟧", b), "**⟦uno**\n\n- **dos**\n# **tres⟧**");
        assert_eq!(styled("⟦**uno**\n\n- **dos**⟧", b), "⟦uno\n\n- dos⟧");
        assert_eq!(styled("**uno ⟦dos⟧ tres**", b), "**uno** ⟦dos⟧ **tres**", "parte de una negrita");
        assert_eq!(styled("⟦uno **dos** tres⟧", b), "**⟦uno dos tres⟧**");
        assert_eq!(styled("⟦uno **dos⟧ tres**", b), "**⟦uno dos⟧ tres**");
        // Cursiva sobre negrita: las dos.
        assert_eq!(styled("**⟦uno⟧**", Style::Mark("*")), "***⟦uno⟧***");
        assert_eq!(styled("***⟦uno⟧***", Style::Mark("*")), "**⟦uno⟧**");
        // Negrita alrededor de un código, sin meter `**` en él.
        assert_eq!(styled("a `⟦x⟧` b", b), "a **`⟦x⟧`** b");
        let red = Style::Paint(edit::Paint::Color, Some("#ff0000"));
        assert_eq!(
            styled("⟦uno\n\ndos⟧", red),
            "<span style=\"color: #FF0000\">⟦uno</span>\n\n<span style=\"color: #FF0000\">dos⟧</span>"
        );
        assert_eq!(
            styled("⟦uno **<span style=\"color: #0000FF\">dos</span>**⟧", Style::Paint(edit::Paint::Color, None)),
            "⟦uno **dos**⟧"
        );
        assert_eq!(styled("⟦   ⟧", b), "=");
    }

    #[test]
    fn links_are_found_with_their_parts() {
        let t = "ver [aquí](https://x.mx) ya";
        let l = marks(t).link_at(t, 6);
        assert_eq!(l.as_ref().and_then(|l| t.get(l.label.clone())), Some("aquí"));
        assert_eq!(l.as_ref().and_then(|l| t.get(l.url.clone())), Some("https://x.mx"));
        assert_eq!(marks(t).link_at(t, 1), None);
    }

    fn token() -> impl Strategy<Value = String> {
        let w = "[a-zñá]{1,5}";
        prop_oneof![
            w.prop_map(|w| w),
            w.prop_map(|w| format!("**{w}**")),
            w.prop_map(|w| format!("*{w}*")),
            w.prop_map(|w| format!("~~{w}~~")),
            w.prop_map(|w| format!("`{w}`")),
            (w, w).prop_map(|(a, b)| format!("**{a} {b}**")),
            (w, w).prop_map(|(a, b)| format!("[{a} {b}](https://x.mx/p)")),
            (w, w, w).prop_map(|(a, b, c)| format!("**{a} *{b}* {c}**")),
            (w, w).prop_map(|(a, b)| format!("[**{a}** {b}](https://x.mx)")),
        ]
    }

    fn line() -> impl Strategy<Value = String> {
        (prop_oneof![Just(""), Just("## "), Just("- "), Just("> ")], prop::collection::vec(token(), 1..6))
            .prop_map(|(lead, toks)| format!("{lead}{}", toks.join(" ")))
    }

    fn doc() -> impl Strategy<Value = String> {
        prop::collection::vec(line(), 1..4).prop_map(|l| l.join("\n"))
    }

    /// Marcas que no deben quedar nunca a la vista.
    fn clean(text: &str) -> bool {
        // La viñeta, la cita y el `#` solo valen al principio de una línea.
        visible(text)
            .lines()
            .all(|l| !l.trim_start_matches(['-', '>', ' ']).contains(['*', '[', ']', '(', ')', '~', '`', '#']))
    }

    proptest! {
        /// Con cualquier documento con formato y el cursor en cualquier sitio donde puede
        /// descansar, Retroceso y Suprimir quitan a lo más una letra visible y no dejan a la
        /// vista ninguna marca.
        #[test]
        fn deleting_never_shows_markdown(t in doc(), pos in 0usize..400, fwd in any::<bool>()) {
            let m = marks(&t);
            prop_assume!(clean(&t));
            let at = t.char_indices().map(|(i, _)| i).chain([t.len()]).nth(pos % (t.chars().count() + 1)).unwrap_or(0);
            let at = m.moved(&t, None, at, None);
            let g = if fwd { m.delete(&t, at) } else { m.backspace(&t, at) };
            let before = visible(&t);
            match g {
                Guard::Edit(n, c) => {
                    prop_assert!(n.is_char_boundary(c));
                    let after = visible(&n);
                    // Lo que se ve pierde a lo más una letra; el `## ` y la viñeta se ven dibujados
                    // (no cuentan como letras) y un salto junto a un título se lleva su marca.
                    let (b, a) = (before.chars().count(), after.chars().count());
                    prop_assert!(a <= b && b - a <= 2, "{t:?} @{at} → {n:?}");
                    // Solo se comprueba si las líneas siguen como estaban (unir dos líneas puede
                    // meter una viñeta o una cita en medio de un renglón: eso ya es texto).
                    if n.lines().count() == t.lines().count() {
                        prop_assert!(clean(&n), "{t:?} @{at} → {n:?}");
                    }
                }
                Guard::Pass | Guard::Eat => {}
            }
        }

        /// Intro en cualquier sitio: las dos mitades conservan su formato y nada queda a la vista.
        #[test]
        fn enter_never_shows_markdown(t in line(), pos in 0usize..400) {
            let m = marks(&t);
            prop_assume!(clean(&t));
            let at = t.char_indices().map(|(i, _)| i).chain([t.len()]).nth(pos % (t.chars().count() + 1)).unwrap_or(0);
            let at = m.moved(&t, None, at, None);
            if let Some((n, c)) = m.enter(&t, at) {
                prop_assert!(n.is_char_boundary(c));
                let mut two = n.clone();
                two.insert_str(c, "\n\n");
                prop_assert_eq!(visible(&two).replace('\n', ""), visible(&t), "{:?} @{} → {:?}", t, at, two);
            }
        }

        /// Texto cualquiera: nada falla y los índices quedan en su sitio.
        #[test]
        fn restyling_keeps_the_text_and_can_be_undone(t in doc(), a in 0usize..300, b in 0usize..300) {
            let at = |c: usize| t.char_indices().nth(c).map_or(t.len(), |(i, _)| i);
            let (a, b) = (at(a.min(b)), at(a.max(b)));
            for w in [Style::Mark("**"), Style::Mark("~~"), Style::Paint(edit::Paint::Color, Some("#112233"))] {
                if let Some((o, x, y)) = marks(&t).restyle(&t, a, b, &w) {
                    if clean(&t) {
                        prop_assert_eq!(visible(&o), visible(&t), "{:?} {:?}", w, o);
                    }
                    prop_assert!(x <= y && y <= o.len() && o.is_char_boundary(x) && o.is_char_boundary(y));
                }
            }
        }

        #[test]
        fn hostile_text_is_safe(t in "\\PC{0,60}", a in 0usize..80, b in 0usize..80) {
            let m = marks(&t);
            let idx: Vec<usize> = t.char_indices().map(|(i, _)| i).chain([t.len()]).collect();
            let a = idx.get(a % idx.len()).copied().unwrap_or(0);
            let b = idx.get(b % idx.len()).copied().unwrap_or(0);
            let (a, b) = (a.min(b), a.max(b));
            for g in [m.backspace(&t, a), m.delete(&t, a)] {
                if let Guard::Edit(n, c) = g {
                    prop_assert!(n.is_char_boundary(c));
                }
            }
            if let Some((n, c)) = m.remove(&t, a, b, a) {
                prop_assert!(n.is_char_boundary(c));
            }
            if let Some((n, c)) = m.enter(&t, a) {
                prop_assert!(n.is_char_boundary(c));
            }
            let s = m.moved(&t, Some(a), b, Some(true));
            prop_assert!(t.is_char_boundary(s));
            let _ = (m.space(a), m.link_at(&t, a), m.at_start(a), m.at_end(&t, a));
        }
    }
}
