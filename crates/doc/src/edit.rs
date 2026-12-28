//! S1.12: lo que hacen las teclas del editor sobre el texto Markdown (funciones puras, sin egui).
//!
//! Las posiciones son **índices de carácter** (como los cursores de egui). Cada función devuelve
//! `None` si no le toca (la tecla hace lo normal) o el texto nuevo con la selección.
//!
//! - [`on_enter`]: en una lista, numerada, de tareas o en una cita, Intro sigue con el mismo
//!   marcador (el número siguiente, una casilla sin marcar); en un elemento vacío, sale de la
//!   lista. Dentro de un bloque de código, lo normal.
//! - [`indent`]: Tab / Mayús+Tab sangran o desangran un elemento de lista.
//! - [`toggle_wrap`]: Ctrl+B / Ctrl+I / tachado: pone o quita las marcas alrededor de la selección.
//! - [`link`]: Ctrl+K: `[texto](url)` con la `url` seleccionada para escribirla.
//! - [`code_exit`]: tres Intro al final de un bloque de código salen de él.
//! - [`set_line_kind`]: Ctrl+Mayús+7/8/9 (lista numerada, viñetas, tareas) y Ctrl+Alt+1–3
//!   (títulos) ponen o quitan el tipo de las líneas seleccionadas.

/// Resultado de una edición: el texto nuevo y la selección (índices de carácter).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub text: String,
    pub sel_start: usize,
    pub sel_end: usize,
}

/// Índice de byte del carácter `ci` (o el final).
fn byte_of(text: &str, ci: usize) -> usize {
    text.char_indices().nth(ci).map_or(text.len(), |(b, _)| b)
}

fn char_of(text: &str, byte: usize) -> usize {
    text.get(..byte).map_or(0, |s| s.chars().count())
}

/// Bytes de la línea que contiene `byte`: (inicio, fin sin el salto).
fn line_at(text: &str, byte: usize) -> (usize, usize) {
    let start = text.get(..byte).and_then(|s| s.rfind('\n')).map_or(0, |i| i + 1);
    let end = text.get(byte..).and_then(|s| s.find('\n')).map_or(text.len(), |i| byte + i);
    (start, end)
}

/// ¿El byte `at` está dentro de un bloque de código cercado? (cercas antes de su línea).
fn in_fence(text: &str, at: usize) -> bool {
    let (start, _) = line_at(text, at);
    let before = text.get(..start).unwrap_or("");
    before
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with("```") || t.starts_with("~~~")
        })
        .count()
        % 2
        == 1
}

/// Prefijo de bloque de una línea: sangría, marcador y casilla.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefix {
    /// Sangría (espacios).
    pub indent: String,
    /// `- `, `* `, `+ `, `3. `, `3) ` o `> `.
    pub marker: String,
    /// Número de una lista numerada.
    pub number: Option<u64>,
    /// `Some(marcada)` en una lista de tareas.
    pub task: Option<bool>,
    /// Bytes que ocupa todo el prefijo.
    pub len: usize,
}

/// El prefijo de lista o cita de `line`, si tiene.
pub fn prefix(line: &str) -> Option<Prefix> {
    let indent_len = line.len() - line.trim_start_matches(' ').len();
    let indent = line.get(..indent_len)?.to_string();
    let rest = line.get(indent_len..)?;
    let (marker, number) = if let Some(r) = rest.strip_prefix("> ") {
        let _ = r;
        ("> ".to_string(), None)
    } else if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        (rest.get(..2)?.to_string(), None)
    } else {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if !(1..=9).contains(&digits) {
            return None;
        }
        let delim = rest.get(digits..digits + 2)?;
        if delim != ". " && delim != ") " {
            return None;
        }
        (rest.get(..digits + 2)?.to_string(), rest.get(..digits)?.parse().ok())
    };
    let after = rest.get(marker.len()..).unwrap_or("");
    let task = if marker != "> " {
        if after.starts_with("[ ] ") || after == "[ ]" {
            Some(false)
        } else if after.starts_with("[x] ") || after.starts_with("[X] ") || after == "[x]" || after == "[X]" {
            Some(true)
        } else {
            None
        }
    } else {
        None
    };
    let task_len = if task.is_some() { after.len().min(4) } else { 0 };
    Some(Prefix { indent, len: indent_len + marker.len() + task_len, marker, number, task })
}

/// Intro en una lista o cita: sigue con el marcador, o sale si el elemento está vacío.
pub fn on_enter(text: &str, cursor: usize) -> Option<Edit> {
    let at = byte_of(text, cursor);
    if in_fence(text, at) {
        return None;
    }
    // Un subelemento vacío sube un nivel (y ya en el primero, sale de la lista).
    let (ls, le) = line_at(text, at);
    let line = text.get(ls..le)?;
    if let Some(p) = prefix(line.get(quote_lead(line)..)?)
        && !p.indent.is_empty()
        && at >= ls + quote_lead(line) + p.len
        && line.get(quote_lead(line) + p.len..).unwrap_or("").trim().is_empty()
        && let Some(e) = indent(text, cursor, true)
    {
        return Some(e);
    }
    // Una lista dentro de una cita (`> - …`, como la de un mapa mental): la regla de la lista,
    // conservando las marcas de cita.
    if let Some(e) = in_quote(text, cursor, on_enter) {
        return e;
    }
    let (start, end) = line_at(text, at);
    let line = text.get(start..end)?;
    let p = prefix(line)?;
    // El cursor dentro del prefijo: lo normal.
    if at < start + p.len {
        return None;
    }
    let content = line.get(p.len..).unwrap_or("").trim();
    if content.is_empty() {
        // Elemento vacío: se quita el marcador (sale de la lista o de la cita).
        let mut out = String::with_capacity(text.len());
        out.push_str(text.get(..start)?);
        out.push_str(text.get(end..)?);
        let c = char_of(&out, start);
        return Some(Edit { text: out, sel_start: c, sel_end: c });
    }
    let marker = match p.number {
        Some(n) => {
            let delim = p.marker.chars().rev().nth(1).unwrap_or('.');
            format!("{}{delim} ", n.saturating_add(1))
        }
        None => p.marker.clone(),
    };
    let task = if p.task.is_some() { "[ ] " } else { "" };
    let insert = format!("\n{}{marker}{task}", p.indent);
    let mut out = String::with_capacity(text.len() + insert.len());
    out.push_str(text.get(..at)?);
    out.push_str(&insert);
    out.push_str(text.get(at..)?);
    let c = cursor + insert.chars().count();
    Some(Edit { text: out, sel_start: c, sel_end: c })
}

/// Bytes de las marcas de cita al principio de una línea (`> `, `> > `…; 0 si no es cita).
pub fn quote_lead(line: &str) -> usize {
    let mut at = 0usize;
    loop {
        let rest = line.get(at..).unwrap_or("");
        let sp = rest.len() - rest.trim_start_matches(' ').len();
        if sp > 3 || !rest.get(sp..).is_some_and(|r| r.starts_with('>')) {
            return at;
        }
        at += sp + 1;
        if line.get(at..).is_some_and(|r| r.starts_with(' ')) {
            at += 1;
        }
    }
}

/// Aplica `f` a una línea de lista dentro de una cita como si no tuviera las marcas de cita, y
/// las vuelve a poner (también en las líneas nuevas). `None`: la línea no es una lista en cita.
fn in_quote(text: &str, cursor: usize, f: impl Fn(&str, usize) -> Option<Edit>) -> Option<Option<Edit>> {
    let at = byte_of(text, cursor);
    let (start, end) = line_at(text, at);
    let line = text.get(start..end)?;
    let q = quote_lead(line);
    if q == 0 {
        return None;
    }
    let inner = line.get(q..)?;
    let p = prefix(inner)?;
    if p.marker == "> " {
        return None;
    }
    let lead = line.get(..q)?;
    let inner_cursor = cursor.checked_sub(char_of(text, start + q))?;
    let Some(e) = f(inner, inner_cursor) else { return Some(None) };
    // Las marcas de cita, también en cada línea nueva.
    let lead_chars = lead.chars().count();
    let rebuilt = e.text.replace('\n', &format!("\n{lead}"));
    let newlines_before = |c: usize| e.text.chars().take(c).filter(|ch| *ch == '\n').count();
    let shift = |c: usize| char_of(text, start) + lead_chars + c + newlines_before(c) * lead_chars;
    let out = format!("{}{lead}{rebuilt}{}", text.get(..start)?, text.get(end..)?);
    Some(Some(Edit { text: out, sel_start: shift(e.sel_start), sel_end: shift(e.sel_end) }))
}

/// La cerca que abre el bloque de código donde está `at` (p. ej. ```` ``` ```` o `~~~~`).
fn open_fence(text: &str, at: usize) -> Option<String> {
    let (start, _) = line_at(text, at);
    text.get(..start)?
        .lines()
        .rev()
        .find(|l| {
            let t = l.trim_start();
            t.starts_with("```") || t.starts_with("~~~")
        })
        .map(|l| {
            let t = l.trim_start();
            let ch = t.chars().next().unwrap_or('`');
            t.chars().take_while(|c| *c == ch).collect()
        })
}

/// Intro en la segunda línea vacía seguida al final de un bloque de código (tres Intro, como en
/// TipTap): sale del bloque. Quita las líneas vacías, cierra la cerca si faltaba y deja el cursor
/// en un párrafo nuevo después.
pub fn code_exit(text: &str, cursor: usize) -> Option<Edit> {
    let at = byte_of(text, cursor);
    if !in_fence(text, at) {
        return None;
    }
    let (start, end) = line_at(text, at);
    if !text.get(start..end)?.trim().is_empty() {
        return None;
    }
    let (ps, pe) = line_at(text, start.checked_sub(1)?);
    if !text.get(ps..pe)?.trim().is_empty() || in_fence(text, ps) != in_fence(text, at) {
        return None;
    }
    let fence = open_fence(text, at)?;
    let fence_char = fence.chars().next()?;
    let rest = text.get(end..)?.trim_start_matches(['\n', '\r']);
    // ¿Solo queda la cerca de cierre (o nada) después? Si hay más código, no es el final.
    let first = rest.lines().next().unwrap_or("");
    let closing = {
        let t = first.trim();
        !t.is_empty() && t.chars().all(|c| c == fence_char) && t.len() >= fence.len()
    };
    if !rest.trim().is_empty() && !closing {
        return None;
    }
    let mut out = String::with_capacity(text.len() + fence.len() + 2);
    out.push_str(text.get(..ps)?);
    let after = if closing {
        out.push_str(first.trim_end());
        rest.get(first.len()..).unwrap_or("").trim_start_matches(['\n', '\r'])
    } else {
        out.push_str(&fence);
        rest
    };
    out.push_str("\n\n");
    let c = out.chars().count();
    out.push_str(after);
    Some(Edit { text: out, sel_start: c, sel_end: c })
}

/// Tipo de línea que ponen los atajos (Ctrl+Mayús+7/8/9, Ctrl+Alt+1–3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Bullet,
    Ordered,
    Task,
    Heading(u8),
}

/// La línea sin su marca de título o de lista (pero con su sangría) y qué tipo era.
fn strip_kind(line: &str) -> (String, &str, Option<LineKind>) {
    let indent_len = line.len() - line.trim_start_matches(' ').len();
    let indent = line.get(..indent_len).unwrap_or("").to_string();
    let rest = line.get(indent_len..).unwrap_or("");
    let hashes = rest.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && (rest.len() == hashes || rest.get(hashes..hashes + 1) == Some(" ")) {
        let body = rest.get(hashes..).unwrap_or("").strip_prefix(' ').unwrap_or("");
        return (indent, body, Some(LineKind::Heading(hashes as u8)));
    }
    match prefix(line) {
        Some(p) if p.marker != "> " => {
            let kind = if p.task.is_some() {
                LineKind::Task
            } else if p.number.is_some() {
                LineKind::Ordered
            } else {
                LineKind::Bullet
            };
            (p.indent.clone(), line.get(p.len..).unwrap_or(""), Some(kind))
        }
        _ => (indent, rest, None),
    }
}

/// Dónde empieza el texto de una línea: tras su cita, su sangría y su marca de título o de lista.
pub fn body_start(line: &str) -> usize {
    line.len() - strip_kind(line.get(quote_lead(line)..).unwrap_or("")).1.len()
}

/// Bytes de las líneas completas que toca la selección. Una selección que acaba justo al principio
/// de una línea no la incluye.
fn line_range(text: &str, sel_start: usize, sel_end: usize) -> (usize, usize) {
    let (a, b) = (byte_of(text, sel_start.min(sel_end)), byte_of(text, sel_start.max(sel_end)));
    let b = if b > a && text.get(..b).is_some_and(|t| t.ends_with('\n')) { b - 1 } else { b };
    (line_at(text, a).0, line_at(text, b).1)
}

/// ¿La línea abre o cierra un bloque de código?
fn is_fence(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("```") || t.starts_with("~~~")
}

/// Reescribe las líneas `[first, last)`: `f` da, por línea, su principio nuevo y cuántos bytes del
/// viejo sustituye (`None`: se queda igual). La selección sigue a su texto (dentro del principio
/// viejo: al inicio del texto). `None` si no cambió nada.
fn rewrite_lines(
    text: &str,
    (first, last): (usize, usize),
    (sel_start, sel_end): (usize, usize),
    mut f: impl FnMut(&str) -> Option<(String, usize)>,
) -> Option<Edit> {
    let mut out = String::with_capacity(text.len() + 64);
    out.push_str(text.get(..first)?);
    // Por línea: (inicio y largo del principio antes; inicio y largo del principio después).
    let mut spans: Vec<(usize, usize, usize, usize)> = Vec::new();
    let mut at = first;
    for (n, line) in text.get(first..last)?.split('\n').enumerate() {
        if n > 0 {
            out.push('\n');
        }
        let (lead, cut) = f(line).unwrap_or_default();
        spans.push((at, cut, out.len(), lead.len()));
        out.push_str(&lead);
        out.push_str(line.get(cut..)?);
        at += line.len() + 1;
    }
    out.push_str(text.get(last..)?);
    if out == text {
        return None;
    }
    let moved = |byte: usize| -> usize {
        let nb = match spans.iter().rev().find(|(os, ..)| *os <= byte) {
            Some(&(os, op, ns, np)) => ns + np + (byte - os).saturating_sub(op),
            None => byte,
        };
        let mut nb = nb.min(out.len());
        while nb > 0 && !out.is_char_boundary(nb) {
            nb -= 1;
        }
        char_of(&out, nb)
    };
    let (s0, s1) = (moved(byte_of(text, sel_start)), moved(byte_of(text, sel_end)));
    Some(Edit { text: out, sel_start: s0, sel_end: s1 })
}

/// Pone (o quita, si todas ya lo son) el tipo de línea en las líneas de la selección. Las líneas
/// en blanco entre párrafos, el código, las tablas y las reglas se quedan como están; dentro de una
/// cita, la marca va después de su `> `.
pub fn set_line_kind(text: &str, sel_start: usize, sel_end: usize, kind: LineKind) -> Option<Edit> {
    let range = line_range(text, sel_start, sel_end);
    let block = text.get(range.0..range.1)?;
    let fenced = in_fence(text, range.0);
    let quote = |l: &str| l.get(..quote_lead(l)).unwrap_or("").len();
    // ¿Qué líneas cambian? Un renglón vacío, solo si no hay otra cosa elegida (el del cursor).
    let mut fence = fenced;
    let mut takes: Vec<bool> = Vec::new();
    let mut blanks: Vec<bool> = Vec::new();
    for l in block.split('\n') {
        let inner = l.get(quote(l)..).unwrap_or("");
        let t = inner.trim();
        let mut ok = true;
        if is_fence(inner) {
            fence = !fence;
            ok = false;
        } else if fence || t.starts_with('|') || (quote(l) > 0 && t.starts_with("[!")) {
            ok = false;
        } else if t.len() >= 3 && ["-", "*", "_"].iter().any(|c| t.replace(' ', "").replace(c, "").is_empty()) {
            // Una regla (`---`).
            ok = false;
        }
        blanks.push(ok && t.is_empty());
        takes.push(ok && !t.is_empty());
    }
    if !takes.contains(&true)
        && let Some(k) = blanks.iter().position(|b| *b)
        && let Some(x) = takes.get_mut(k)
    {
        *x = true;
    }
    if !takes.contains(&true) {
        return None;
    }
    let all_same = block
        .split('\n')
        .zip(&takes)
        .filter(|(_, t)| **t)
        .all(|(l, _)| strip_kind(l.get(quote(l)..).unwrap_or("")).2 == Some(kind));
    let mut takes = takes.into_iter();
    let mut n = 0usize;
    rewrite_lines(text, range, (sel_start, sel_end), |l| {
        if !takes.next().unwrap_or(false) {
            return None;
        }
        let q = quote(l);
        let (indent, body, _) = strip_kind(l.get(q..)?);
        n += 1;
        let mark = if all_same {
            indent
        } else {
            match kind {
                LineKind::Bullet => format!("{indent}- "),
                LineKind::Ordered => format!("{indent}{n}. "),
                LineKind::Task => format!("{indent}- [ ] "),
                LineKind::Heading(h) => format!("{} ", "#".repeat(usize::from(h.clamp(1, 6)))),
            }
        };
        Some((format!("{}{mark}", l.get(..q)?), l.len() - body.len()))
    })
}

/// Cita (`> `) en las líneas de la selección; si todas lo son, la quita. Las líneas en blanco de en
/// medio también se citan, para que quede una sola cita.
pub fn toggle_quote(text: &str, sel_start: usize, sel_end: usize) -> Option<Edit> {
    let range = line_range(text, sel_start, sel_end);
    if in_fence(text, range.0) {
        return None;
    }
    let block = text.get(range.0..range.1)?;
    let quoted = |l: &str| l.trim_start().starts_with('>');
    let empty = block.trim().is_empty();
    let all = !empty && block.split('\n').filter(|l| !l.trim().is_empty()).all(quoted);
    rewrite_lines(text, range, (sel_start, sel_end), |l| {
        if all {
            let t = l.trim_start();
            let rest = t.strip_prefix("> ").or_else(|| t.strip_prefix('>'))?;
            Some((String::new(), l.len() - rest.len()))
        } else if quoted(l) {
            None
        } else if l.is_empty() && !empty {
            Some((">".into(), 0))
        } else {
            Some(("> ".into(), 0))
        }
    })
}

/// Las líneas de la selección como bloque de código (con sus líneas en blanco alrededor); si la
/// selección está dentro de uno, le quita las cercas.
pub fn toggle_code_block(text: &str, sel_start: usize, sel_end: usize) -> Option<Edit> {
    let (first, last) = line_range(text, sel_start, sel_end);
    let (a, b) = (byte_of(text, sel_start), byte_of(text, sel_end));
    if in_fence(text, first) || is_fence(text.get(first..last)?.lines().next().unwrap_or("")) {
        // La cerca que abre (en esta línea o arriba) y la que cierra.
        let mut open = None;
        let mut at = 0usize;
        for l in text.split_inclusive('\n') {
            let end = at + l.len();
            if is_fence(l) {
                match open {
                    None => open = Some((at, end)),
                    Some((os, oe)) => {
                        if first >= os && first < end {
                            let inside = text.get(oe..at)?;
                            let out = format!("{}{inside}{}", text.get(..os)?, text.get(end..)?);
                            let moved = |x: usize| char_of(&out, os + x.clamp(oe, at) - oe);
                            return Some(Edit { sel_start: moved(a), sel_end: moved(b), text: out });
                        }
                        open = None;
                    }
                }
            }
            at = end;
        }
        // Sin cerrar: solo se quita la que abre.
        let (os, oe) = open?;
        let out = format!("{}{}", text.get(..os)?, text.get(oe..)?);
        let moved = |x: usize| char_of(&out, os + x.max(oe) - oe);
        return Some(Edit { sel_start: moved(a), sel_end: moved(b), text: out });
    }
    let body = text.get(first..last)?;
    // Una cerca más larga que las que haya dentro.
    let run = body.lines().map(|l| l.trim_start().chars().take_while(|c| *c == '`').count()).max().unwrap_or(0);
    let fence = "`".repeat(run.max(2) + 1);
    let mut out = text.get(..first)?.trim_end_matches(['\n', '\r']).to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(&fence);
    out.push('\n');
    let start = out.len();
    out.push_str(body);
    out.push('\n');
    out.push_str(&fence);
    let rest = text.get(last..)?;
    let after = rest.trim_start_matches(['\n', '\r']);
    if after.is_empty() {
        out.push_str(rest);
    } else {
        out.push_str("\n\n");
        out.push_str(after);
    }
    let moved = |x: usize| char_of(&out, start + x.clamp(first, last) - first);
    Some(Edit { sel_start: moved(a), sel_end: moved(b), text: out })
}

/// Tab (o Mayús+Tab con `outdent`) en un elemento de lista: dos espacios más o menos al principio.
pub fn indent(text: &str, cursor: usize, outdent: bool) -> Option<Edit> {
    let at = byte_of(text, cursor);
    if in_fence(text, at) {
        return None;
    }
    // Una lista dentro de una cita (`>   - …`): la sangría va tras la marca de cita.
    let (start, end) = line_at(text, at);
    let whole = text.get(start..end)?;
    let q = quote_lead(whole);
    let line = whole.get(q..)?;
    let p = prefix(line)?;
    if p.marker == "> " {
        return None;
    }
    let (add, remove) = indent_amounts(text, start, q > 0, &p);
    let mut out = String::with_capacity(text.len() + 8);
    out.push_str(text.get(..start + q)?);
    let delta: isize = if outdent {
        let remove = p.indent.len().min(remove);
        if remove == 0 {
            return None;
        }
        out.push_str(line.get(remove..)?);
        -(remove as isize)
    } else {
        if add == 0 {
            return None;
        }
        out.push_str(&" ".repeat(add));
        out.push_str(line);
        add as isize
    };
    out.push_str(text.get(end..)?);
    let c = cursor.saturating_add_signed(delta).max(char_of(text, start + q));
    Some(Edit { text: out, sel_start: c, sel_end: c })
}

/// Cuánto sangrar y cuánto quitar a la línea que empieza en `start` (con prefijo `p`): para meterla
/// bajo el elemento de arriba hace falta el ancho de su marca (`1. ` son 3, `10. ` 4, `- ` 2; si no,
/// Markdown no la toma como subnivel de una lista numerada); para sacarla, volver a la sangría de su
/// padre.
fn indent_amounts(text: &str, start: usize, quoted: bool, p: &Prefix) -> (usize, usize) {
    let mine = p.indent.len();
    let above: Vec<Prefix> = text
        .get(..start)
        .unwrap_or("")
        .lines()
        .rev()
        .take(500)
        .take_while(|l| (quote_lead(l) > 0) == quoted)
        .filter_map(|l| prefix(l.get(quote_lead(l)..)?))
        .filter(|q| q.marker != "> ")
        .collect();
    // El hermano de arriba (misma sangría): su marca da cuánto meterse. Sin él (el primero de su
    // nivel) no hay bajo quién meterse: con más sangría Markdown dejaría de verlo como lista.
    let add = above
        .iter()
        .take_while(|q| q.indent.len() >= mine)
        .find(|q| q.indent.len() == mine)
        .map_or(0, |q| q.marker.len());
    // El padre (menos sangría): volver a su sangría.
    let remove = above.iter().find(|q| q.indent.len() < mine).map_or(mine.min(2), |q| mine - q.indent.len());
    (add, remove)
}

/// Tab / Mayús+Tab con varias líneas elegidas: sangra (o quita sangría a) cada elemento de lista de
/// la selección. Con una sola línea, como [`indent`]. Deja elegidas las líneas completas.
pub fn indent_lines(text: &str, sel_start: usize, sel_end: usize, outdent: bool) -> Option<Edit> {
    let (a, b) = (sel_start.min(sel_end), sel_start.max(sel_end));
    let (ab, bb) = (byte_of(text, a), byte_of(text, b));
    let (first, _) = line_at(text, ab);
    // Una selección que acaba justo al principio de una línea no la incluye.
    let last_at = if bb > ab && text.get(..bb).is_some_and(|t| t.ends_with('\n')) { bb - 1 } else { bb };
    let (_, last_end) = line_at(text, last_at);
    if !text.get(first..last_end).is_some_and(|t| t.contains('\n')) {
        return indent(text, sel_start, outdent);
    }
    // De arriba abajo; lo que cuelga de un elemento se mueve con él (conserva la jerarquía).
    let mut out = text.get(..first)?.to_string();
    let mut changed = false;
    // El último elemento movido por su cuenta: (sangría que tenía, cuánto se movió).
    let mut root: Option<(usize, usize)> = None;
    let mut fence = in_fence(text, first);
    for (n, line) in text.get(first..last_end)?.split('\n').enumerate() {
        if n > 0 {
            out.push('\n');
        }
        let q = quote_lead(line);
        let inner = line.get(q..)?;
        fence ^= is_fence(inner);
        let Some(p) = prefix(inner).filter(|p| p.marker != "> " && !fence) else {
            out.push_str(line);
            continue;
        };
        let mine = p.indent.len();
        let by = match root {
            Some((r, by)) if mine > r => by,
            _ => {
                let (add, remove) = indent_amounts(&out, out.len(), q > 0, &p);
                let by = if outdent { remove } else { add };
                root = Some((mine, by));
                by
            }
        };
        out.push_str(line.get(..q)?);
        if outdent {
            let by = by.min(mine);
            changed |= by > 0;
            out.push_str(inner.get(by..)?);
        } else {
            changed |= by > 0;
            out.push_str(&" ".repeat(by));
            out.push_str(inner);
        }
    }
    out.push_str(text.get(last_end..)?);
    if !changed {
        return None;
    }
    let delta = out.chars().count() as isize - text.chars().count() as isize;
    let end = char_of(text, last_end).saturating_add_signed(delta);
    Some(Edit { text: out, sel_start: char_of(text, first), sel_end: end })
}

/// ¿La línea del cursor es un elemento de una lista (también dentro de una cita)? Ahí Tab es
/// siempre de la lista, aunque ya no pueda sangrar más.
pub fn in_list(text: &str, cursor: usize) -> bool {
    let at = byte_of(text, cursor);
    if in_fence(text, at) {
        return false;
    }
    let (start, end) = line_at(text, at);
    let line = text.get(start..end).unwrap_or("");
    prefix(line.get(quote_lead(line)..).unwrap_or("")).is_some_and(|p| p.marker != "> ")
}

/// Vuelve a numerar las listas numeradas (`1.`, `2.`… por nivel; cada lista conserva su primer
/// número; las sublistas empiezan en 1) tras agregar, quitar o mover elementos. `None` si ya estaban bien. Devuelve también,
/// por línea, cuántos caracteres cambió (para mover el cursor).
pub fn renumber(text: &str) -> Option<(String, Vec<(usize, isize)>)> {
    // Pila de listas abiertas: (sangría, número siguiente; `None` = viñetas).
    let mut stack: Vec<(usize, Option<u64>)> = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut deltas: Vec<(usize, isize)> = Vec::new();
    let mut fence: Option<String> = None;
    let mut line_char = 0usize;
    let mut changed = false;
    for (n, raw) in text.split_inclusive('\n').enumerate() {
        let line = raw.trim_end_matches(['\n', '\r']);
        let nl = raw.get(line.len()..).unwrap_or("");
        let t = line.trim_start();
        let mut new_line: Option<String> = None;
        if let Some(f) = &fence {
            if t.starts_with(f.as_str()) {
                fence = None;
            }
        } else if t.starts_with("```") || t.starts_with("~~~") {
            fence = Some(t.chars().take_while(|c| *c == '`' || *c == '~').collect());
        } else if t.is_empty() {
            // Una línea en blanco no corta la lista (lista «suelta»).
        } else if let Some(p) = prefix(line).filter(|p| p.marker != "> ") {
            let ind = p.indent.len();
            while stack.last().is_some_and(|(i, _)| *i > ind) {
                stack.pop();
            }
            match (stack.last_mut(), p.number) {
                (Some((i, Some(next))), Some(num)) if *i == ind => {
                    if num != *next {
                        let delim = p.marker.get(p.marker.len().saturating_sub(2)..).unwrap_or(". ");
                        let rest = line.get(p.indent.len() + p.marker.len()..).unwrap_or("");
                        new_line = Some(format!("{}{}{delim}{rest}", p.indent, *next));
                    }
                    *next = next.saturating_add(1);
                }
                (Some((i, kind)), _) if *i == ind => {
                    // Cambia de numerada a viñetas (o al revés): otra lista.
                    *kind = p.number.map(|x| x.saturating_add(1));
                }
                _ => {
                    // Una sublista numerada empieza en 1 (como en Word); una lista de primer nivel
                    // conserva su primer número.
                    let first = match p.number {
                        Some(num) if !stack.is_empty() && num != 1 => {
                            let delim = p.marker.get(p.marker.len().saturating_sub(2)..).unwrap_or(". ");
                            let rest = line.get(p.indent.len() + p.marker.len()..).unwrap_or("");
                            new_line = Some(format!("{}1{delim}{rest}", p.indent));
                            Some(1)
                        }
                        other => other,
                    };
                    stack.push((ind, first.map(|x| x.saturating_add(1))));
                }
            }
        } else if line.starts_with(' ') {
            // Continuación de un elemento.
        } else {
            stack.clear();
        }
        match new_line {
            Some(l) => {
                let d = l.chars().count() as isize - line.chars().count() as isize;
                deltas.push((line_char, d));
                out.push_str(&l);
                changed = true;
            }
            None => out.push_str(line),
        }
        out.push_str(nl);
        line_char += raw.chars().count();
        if n > 20_000 {
            out.push_str(text.get(out.len()..).unwrap_or(""));
            break;
        }
    }
    changed.then_some((out, deltas))
}

/// Mueve una posición (en caracteres) según los cambios de [`renumber`].
pub fn renumber_shift(pos: usize, deltas: &[(usize, isize)]) -> usize {
    let mut p = pos as isize;
    for (line_start, d) in deltas {
        // El cambio está en la marca, al principio de la línea: mueve lo que va después.
        if (*line_start as isize) < pos as isize {
            p += d;
        }
    }
    p.max(0) as usize
}

/// Pegar varias líneas dentro de una cita (`> `, como un mapa mental o un aviso): cada línea
/// pegada lleva las marcas de cita de la línea del cursor, con su sangría. Si el cursor está en un
/// elemento vacío (`> - `) y lo pegado ya trae su viñeta, no se repite. `None` fuera de una cita o
/// si lo pegado es una sola línea (eso lo hace el campo).
pub fn paste_in_quote(text: &str, sel_start: usize, sel_end: usize, pasted: &str) -> Option<Edit> {
    let (a, b) = (sel_start.min(sel_end), sel_start.max(sel_end));
    let (ab, bb) = (byte_of(text, a), byte_of(text, b));
    if in_fence(text, ab) || !pasted.contains('\n') {
        return None;
    }
    let (start, _) = line_at(text, ab);
    let line = text.get(start..)?.lines().next().unwrap_or("");
    let q = quote_lead(line);
    if q == 0 {
        return None;
    }
    let lead = line.get(..q)?;
    let pasted = pasted.replace("\r\n", "\n");
    let lines: Vec<&str> = pasted.trim_end_matches('\n').split('\n').take(10_000).collect();
    // Lo que hay entre la cita y el cursor: si es solo una viñeta vacía y lo pegado trae la suya,
    // se quita la de la línea.
    let typed = text.get(start + q..ab).unwrap_or("");
    let first_has_marker = lines.first().and_then(|l| prefix(l)).is_some_and(|p| p.marker != "> ");
    let empty_item = typed.trim().is_empty() || prefix(typed).is_some_and(|p| p.marker != "> " && typed.len() == p.len);
    let cut = if empty_item && first_has_marker { start + q } else { ab };
    let mut ins = String::with_capacity(pasted.len() + lines.len() * lead.len());
    for (k, l) in lines.iter().enumerate() {
        if k > 0 {
            ins.push('\n');
            ins.push_str(lead);
        }
        // Lo pegado que ya venía citado (copiado de otra cita) no se cita dos veces.
        let l = if k > 0 {
            l.strip_prefix(lead)
                .or_else(|| l.strip_prefix('>').map(str::trim_start))
                .filter(|_| l.starts_with('>'))
                .unwrap_or(l)
        } else {
            l
        };
        ins.push_str(l);
    }
    let out = format!("{}{ins}{}", text.get(..cut)?, text.get(bb..)?);
    let c = char_of(text, cut) + ins.chars().count();
    Some(Edit { text: out, sel_start: c, sel_end: c })
}

/// Pone (o quita, si ya están) las marcas `mark` alrededor de la selección. Sin selección, deja
/// el cursor entre las marcas.
pub fn toggle_wrap(text: &str, sel_start: usize, sel_end: usize, mark: &str) -> Edit {
    let (a, b) = (sel_start.min(sel_end), sel_start.max(sel_end));
    let (ab, bb) = (byte_of(text, a), byte_of(text, b));
    let m = mark.chars().count();
    let before = text.get(..ab).unwrap_or("");
    let after = text.get(bb..).unwrap_or("");
    let inside = text.get(ab..bb).unwrap_or("");
    // Ya rodeada: se quitan las marcas.
    if before.ends_with(mark) && after.starts_with(mark) && !inside.is_empty() {
        let out = format!(
            "{}{inside}{}",
            before.get(..before.len() - mark.len()).unwrap_or(""),
            after.get(mark.len()..).unwrap_or("")
        );
        return Edit { text: out, sel_start: a - m, sel_end: b - m };
    }
    if inside.starts_with(mark) && inside.ends_with(mark) && inside.chars().count() >= 2 * m {
        let core = inside.get(mark.len()..inside.len() - mark.len()).unwrap_or("");
        let out = format!("{before}{core}{after}");
        return Edit { text: out, sel_start: a, sel_end: b - 2 * m };
    }
    let out = format!("{before}{mark}{inside}{mark}{after}");
    Edit { text: out, sel_start: a + m, sel_end: b + m }
}

/// Color del texto o resaltado (como IureEditor 1.x, HTML dentro del Markdown).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paint {
    /// `<span style="color: #RRGGBB">…</span>`
    Color,
    /// `<mark style="background-color: #RRGGBB">…</mark>`
    Highlight,
}

/// `#RRGGBB` válido (en mayúsculas), o `None`.
pub fn hex_color(c: &str) -> Option<String> {
    let h = c.trim().strip_prefix('#')?;
    (h.len() == 6 && h.chars().all(|x| x.is_ascii_hexdigit())).then(|| format!("#{}", h.to_ascii_uppercase()))
}

/// Las etiquetas de apertura y cierre de una pintura.
pub fn paint_tags(kind: Paint, color: &str) -> (String, &'static str) {
    match kind {
        Paint::Color => (format!("<span style=\"color: {color}\">"), "</span>"),
        Paint::Highlight => (format!("<mark style=\"background-color: {color}\">"), "</mark>"),
    }
}

/// La etiqueta de apertura de esa pintura con la que termina `before`, si la hay (su largo en bytes).
fn open_tag_at_end(before: &str, kind: Paint) -> Option<usize> {
    let start = before.rfind('<')?;
    let tag = before.get(start..)?;
    let ok = match kind {
        Paint::Color => tag.starts_with("<span") && tag.contains("color"),
        Paint::Highlight => tag.starts_with("<mark"),
    };
    (ok && tag.ends_with('>') && !tag.contains('\n')).then_some(tag.len())
}

/// Pone el color (o el resaltado) a la selección; con `None` lo quita. Si la selección ya tiene esa
/// pintura justo alrededor, se cambia (o se quita) en vez de anidar otra.
pub fn paint(text: &str, sel_start: usize, sel_end: usize, kind: Paint, color: Option<&str>) -> Edit {
    let (a, b) = (sel_start.min(sel_end), sel_start.max(sel_end));
    let (ab, bb) = (byte_of(text, a), byte_of(text, b));
    let before = text.get(..ab).unwrap_or("");
    let after = text.get(bb..).unwrap_or("");
    let inside = text.get(ab..bb).unwrap_or("");
    let color = color.and_then(hex_color);
    let close = paint_tags(kind, "").1;
    let (before, after, shift) = match open_tag_at_end(before, kind) {
        Some(n) if after.starts_with(close) => {
            let open = before.get(before.len() - n..).unwrap_or("");
            (before.get(..before.len() - n).unwrap_or(""), after.get(close.len()..).unwrap_or(""), open.chars().count())
        }
        _ => (before, after, 0),
    };
    match color {
        Some(c) if !inside.is_empty() => {
            let (open, close) = paint_tags(kind, &c);
            let n = open.chars().count();
            Edit {
                text: format!("{before}{open}{inside}{close}{after}"),
                sel_start: a - shift + n,
                sel_end: b - shift + n,
            }
        }
        _ => Edit { text: format!("{before}{inside}{after}"), sel_start: a - shift, sel_end: b - shift },
    }
}

/// Ctrl+K: `[selección](url)` con «url» seleccionada para escribir la dirección.
pub fn link(text: &str, sel_start: usize, sel_end: usize) -> Edit {
    let (a, b) = (sel_start.min(sel_end), sel_start.max(sel_end));
    let (ab, bb) = (byte_of(text, a), byte_of(text, b));
    let inside = text.get(ab..bb).unwrap_or("");
    let label = if inside.is_empty() { "texto" } else { inside };
    let out = format!("{}[{label}](url){}", text.get(..ab).unwrap_or(""), text.get(bb..).unwrap_or(""));
    let url_at = a + 1 + label.chars().count() + 2;
    Edit { text: out, sel_start: url_at, sel_end: url_at + 3 }
}

#[cfg(test)]
mod tests {

    /// Regresión (dueño 2026-11-23): con varias líneas elegidas, Tab sangra todas; en una lista
    /// numerada se mete bajo el número de arriba (3 espacios para `1. `), y Mayús+Tab vuelve.
    #[test]
    fn tab_indents_every_selected_line_under_its_number() {
        use super::{indent_lines, renumber};
        let t = "1. uno\n2. dos\n3. tres\n4. cuatro";
        // Elegidas «dos» y «tres».
        let e = indent_lines(t, 8, 20, false).unwrap();
        assert_eq!(e.text, "1. uno\n   2. dos\n   3. tres\n4. cuatro");
        let (r, _) = renumber(&e.text).unwrap();
        assert_eq!(r, "1. uno\n   1. dos\n   2. tres\n2. cuatro");
        let back = indent_lines(&r, e.sel_start, e.sel_end, true).unwrap();
        let (r, _) = renumber(&back.text).unwrap();
        assert_eq!(r, "1. uno\n2. dos\n3. tres\n4. cuatro");
        // Con una sola línea, como siempre; con viñetas, 2 espacios.
        assert_eq!(indent_lines("- a\n- b", 5, 5, false).unwrap().text, "- a\n  - b");
    }

    /// Regresión (dueño 2026-11-23): agregar o borrar elementos de una lista numerada la renumera,
    /// por nivel; el primer número de cada lista se respeta; el cursor sigue en su lugar.
    /// Regresión (dueño 2026-11-23): pegar una lista con sangrías dentro de un mapa mental ponía
    /// todo en un solo nodo. Cada línea va con su `> ` y su sangría.
    #[test]
    fn pasting_lines_into_a_quote_quotes_each_one() {
        use super::paste_in_quote;
        let t = "> [!MINDMAP] Proyectos\n> - ";
        let c = t.chars().count();
        let e = paste_in_quote(t, c, c, "- Iurefficient\n  - App\n  - Portal\n- Salud\n").unwrap();
        assert_eq!(e.text, "> [!MINDMAP] Proyectos\n> - Iurefficient\n>   - App\n>   - Portal\n> - Salud");
        assert_eq!(e.sel_end, e.text.chars().count());
        // Texto simple: cada línea citada, sin quitar lo escrito.
        let e = paste_in_quote("> Nota: ", 8, 8, "uno\ndos").unwrap();
        assert_eq!(e.text, "> Nota: uno\n> dos");
        assert!(paste_in_quote("fuera", 5, 5, "a\nb").is_none());
        assert!(paste_in_quote("> una", 5, 5, "sola").is_none());
    }

    #[test]
    fn numbered_lists_are_renumbered() {
        use super::{renumber, renumber_shift};
        assert!(renumber("1. a\n2. b\n   1. c\n3. d").is_none(), "ya bien");
        let (r, d) = renumber("1. a\n1. b\n1. c").unwrap();
        assert_eq!(r, "1. a\n2. b\n3. c");
        assert_eq!(renumber_shift(10, &d), 10, "el ancho no cambió");
        // Borrar el 2: el 3 pasa a 2 y el 10 a 9 (el cursor retrocede un carácter).
        let (r, d) = renumber("1. a\n3. c\n4. d\n5. e\n6. f\n7. g\n8. h\n9. i\n10. j").unwrap();
        assert!(r.ends_with("\n9. j"), "{r}");
        let end = "1. a\n3. c\n4. d\n5. e\n6. f\n7. g\n8. h\n9. i\n10. j".chars().count();
        assert_eq!(renumber_shift(end, &d), r.chars().count());
        // Una lista que empieza en 5 sigue en 5; un párrafo corta la lista; el código no se toca.
        assert_eq!(renumber("5. a\n5. b").unwrap().0, "5. a\n6. b");
        assert!(renumber("1. a\n\nTexto\n\n1. b").is_none());
        assert!(renumber("```\n1. a\n1. b\n```").is_none());
        // Con `)` y en sublistas.
        assert_eq!(renumber("1) a\n   1) x\n   5) y\n1) b").unwrap().0, "1) a\n   1) x\n   2) y\n2) b");
    }

    #[test]
    fn paint_wraps_changes_and_removes() {
        use super::{Paint, paint};
        let t = "uno dos tres";
        let e = paint(t, 4, 7, Paint::Color, Some("#ff0000"));
        assert_eq!(e.text, "uno <span style=\"color: #FF0000\">dos</span> tres");
        let (a, b) = (e.sel_start, e.sel_end);
        assert_eq!(e.text.chars().skip(a).take(b - a).collect::<String>(), "dos");
        // Otro color: se cambia, no se anida.
        let e2 = paint(&e.text, a, b, Paint::Color, Some("#0000FF"));
        assert_eq!(e2.text, "uno <span style=\"color: #0000FF\">dos</span> tres");
        // Sin color: se quita.
        let e3 = paint(&e2.text, e2.sel_start, e2.sel_end, Paint::Color, None);
        assert_eq!((e3.text.as_str(), e3.sel_start, e3.sel_end), (t, 4, 7));
        let h = paint(t, 0, 3, Paint::Highlight, Some("#FFF2CC"));
        assert_eq!(h.text, "<mark style=\"background-color: #FFF2CC\">uno</mark> dos tres");
        // Un color que no es `#RRGGBB` no entra.
        assert_eq!(paint(t, 0, 3, Paint::Color, Some("red\" onload=\"x")).text, t);
    }

    #[test]
    fn lists_inside_quotes_continue_and_indent() {
        use super::{indent, on_enter};
        // Intro en un elemento de un mapa mental: otro elemento, con su `> `.
        let t = "> [!MINDMAP] C\n> - Uno";
        let e = on_enter(t, t.chars().count()).unwrap();
        assert_eq!(e.text, "> [!MINDMAP] C\n> - Uno\n> - ");
        assert_eq!(e.sel_start, e.text.chars().count());
        // Tab lo hace hijo; Mayús+Tab lo regresa.
        let i = indent(&e.text, e.sel_start, false).unwrap();
        assert_eq!(i.text, "> [!MINDMAP] C\n> - Uno\n>   - ");
        assert_eq!(i.sel_start, i.text.chars().count());
        let o = indent(&i.text, i.sel_start, true).unwrap();
        assert_eq!(o.text, e.text);
        // Intro en el elemento vacío sale de la lista (queda la cita); otra vez, de la cita.
        let x = on_enter(&e.text, e.sel_start).unwrap();
        assert_eq!(x.text, "> [!MINDMAP] C\n> - Uno\n> ");
        // Fuera de las citas, igual que siempre.
        assert_eq!(on_enter("- a", 3).unwrap().text, "- a\n- ");
    }

    #[test]
    fn three_enters_leave_a_code_block() {
        // Sin cerrar: se cierra la cerca y el cursor queda en un párrafo nuevo.
        let t = "```rust\nfn f() {}\n\n";
        let e = code_exit(t, t.chars().count()).unwrap();
        assert_eq!(e.text, "```rust\nfn f() {}\n```\n\n");
        assert_eq!(e.sel_start, e.text.chars().count());
        // Cerrado: se respeta la cerca y lo que sigue.
        let t = "```\nx\n\n\n```\ndespués";
        // La segunda línea vacía empieza en el carácter 7.
        let e = code_exit(t, 7).unwrap();
        assert_eq!(e.text, "```\nx\n```\n\ndespués");
        assert_eq!(&e.text.chars().take(e.sel_start).collect::<String>(), "```\nx\n```\n\n");
        // Con una sola línea vacía, o con más código después, o fuera de código: lo normal.
        assert!(code_exit("```\nx\n", 6).is_none());
        assert!(code_exit("```\nx\n\n\ny\n```", 6).is_none());
        assert!(code_exit("párrafo\n\n", 10).is_none());
    }

    /// Regresión (dueño 2026-12-28): varios párrafos elegidos y «lista numerada» — todos, sin tocar
    /// las líneas en blanco, el código ni las tablas.
    #[test]
    fn line_kind_covers_every_selected_paragraph() {
        let t = "uno\n\ndos\n\ntres\n";
        let n = t.chars().count();
        let e = set_line_kind(t, 0, n, LineKind::Ordered).unwrap();
        assert_eq!(e.text, "1. uno\n\n2. dos\n\n3. tres\n");
        let back = set_line_kind(&e.text, 0, e.sel_end, LineKind::Ordered).unwrap();
        assert_eq!(back.text, t, "otra vez: se quita y queda igual que antes");
        let t = "a\n\n```\nx\n```\n\n| a |\n| - |\n\n---\n\nb";
        let e = set_line_kind(t, 0, t.chars().count(), LineKind::Bullet).unwrap();
        assert_eq!(e.text, "- a\n\n```\nx\n```\n\n| a |\n| - |\n\n---\n\n- b");
        // En una línea en blanco, la del cursor; en una cita, tras su marca.
        let e = set_line_kind("a\n\n\n\nb", 3, 3, LineKind::Task).unwrap();
        assert_eq!((e.text.as_str(), e.sel_end), ("a\n\n- [ ] \n\nb", 9));
        assert_eq!(set_line_kind("> cita", 6, 6, LineKind::Bullet).unwrap().text, "> - cita");
        assert!(set_line_kind("> [!NOTE] x", 11, 11, LineKind::Bullet).is_none());
        // Hasta el principio de la línea siguiente (triple clic): esa no.
        assert_eq!(set_line_kind("a\nb", 0, 2, LineKind::Bullet).unwrap().text, "- a\nb");
    }

    #[test]
    fn quote_covers_the_selection_and_keeps_it() {
        let t = "uno\n\ndos";
        let e = toggle_quote(t, 1, 8).unwrap();
        assert_eq!((e.text.as_str(), e.sel_start, e.sel_end), ("> uno\n>\n> dos", 3, 13));
        let back = toggle_quote(&e.text, e.sel_start, e.sel_end).unwrap();
        assert_eq!((back.text.as_str(), back.sel_start, back.sel_end), (t, 1, 8));
        assert_eq!(toggle_quote("", 0, 0).unwrap().text, "> ");
        assert!(toggle_quote("```\nx", 5, 5).is_none());
    }

    #[test]
    fn code_block_wraps_the_lines_and_unwraps() {
        let t = "uno\ndos\ntres\n";
        let e = toggle_code_block(t, 4, 7).unwrap();
        assert_eq!(e.text, "uno\n\n```\ndos\n```\n\ntres\n");
        let sel: String = e.text.chars().skip(e.sel_start).take(e.sel_end - e.sel_start).collect();
        assert_eq!(sel, "dos");
        let back = toggle_code_block(&e.text, e.sel_start, e.sel_end).unwrap();
        assert_eq!(back.text, "uno\n\ndos\n\ntres\n");
        assert!(toggle_code_block("~~~\nx\n~~~", 4, 5).is_some_and(|e| e.text == "x\n"));
    }

    #[test]
    fn indenting_many_keeps_the_hierarchy() {
        let t = "- a\n- b\n  - c\n- d";
        let e = indent_lines(t, 4, t.chars().count(), false).unwrap();
        assert_eq!(e.text, "- a\n  - b\n    - c\n  - d");
        assert_eq!(indent_lines(&e.text, e.sel_start, e.sel_end, true).unwrap().text, t);
    }

    #[test]
    fn enter_on_an_empty_nested_item_goes_up_a_level() {
        let t = "- a\n  - ";
        let e = on_enter(t, 8).unwrap();
        assert_eq!((e.text.as_str(), e.sel_end), ("- a\n- ", 6));
        assert_eq!(on_enter(&e.text, 6).unwrap().text, "- a\n");
    }

    /// Tab no mete un elemento más de un nivel bajo el de arriba (con más, deja de ser lista).
    #[test]
    fn tab_stops_one_level_below() {
        assert!(indent("- a", 3, false).is_none(), "el primero no tiene bajo quién");
        assert!(indent("1. a\n   1. b", 12, false).is_none());
        assert_eq!(indent("- a\n  - b\n  - c", 15, false).unwrap().text, "- a\n  - b\n    - c");
        assert!(in_list("- a", 3) && in_list("> 1. a", 6) && !in_list("a", 1) && !in_list("```\n- a", 7));
    }

    #[test]
    fn line_kind_shortcuts_set_and_toggle() {
        let e = set_line_kind("uno\ndos", 0, 7, LineKind::Ordered).unwrap();
        assert_eq!(e.text, "1. uno\n2. dos");
        assert_eq!((e.sel_start, e.sel_end), (3, 13), "la selección sigue a su texto");
        let e = set_line_kind(&e.text, 3, 13, LineKind::Ordered).unwrap();
        assert_eq!(e.text, "uno\ndos", "otra vez: se quita");
        let e = set_line_kind("- [x] hecha", 11, 11, LineKind::Bullet).unwrap();
        assert_eq!(e.text, "- hecha");
        assert_eq!(e.sel_start, 7);
        let e = set_line_kind("  - sub", 7, 7, LineKind::Task).unwrap();
        assert_eq!(e.text, "  - [ ] sub", "conserva la sangría");
        let e = set_line_kind("## Título", 4, 4, LineKind::Heading(1)).unwrap();
        assert_eq!(e.text, "# Título");
        assert_eq!(e.sel_start, 3);
        assert_eq!(set_line_kind("# T", 3, 3, LineKind::Heading(1)).unwrap().text, "T");
        assert!(set_line_kind("```\nx", 5, 5, LineKind::Bullet).is_none(), "nada dentro de código");
    }
    use super::*;

    fn at(text: &str, marker: char) -> (String, usize) {
        let i = text.chars().position(|c| c == marker).unwrap();
        (text.replacen(marker, "", 1), i)
    }

    #[test]
    fn enter_continues_lists_and_quotes() {
        let (t, c) = at("- uno|", '|');
        assert_eq!(on_enter(&t, c).unwrap().text, "- uno\n- ");
        let (t, c) = at("  3. tres|\n", '|');
        assert_eq!(on_enter(&t, c).unwrap().text, "  3. tres\n  4. \n");
        let (t, c) = at("1) a|", '|');
        assert_eq!(on_enter(&t, c).unwrap().text, "1) a\n2) ");
        let (t, c) = at("- [x] hecha|", '|');
        let e = on_enter(&t, c).unwrap();
        assert_eq!(e.text, "- [x] hecha\n- [ ] ");
        assert_eq!(e.sel_start, e.text.chars().count());
        let (t, c) = at("> cita|", '|');
        assert_eq!(on_enter(&t, c).unwrap().text, "> cita\n> ");
        // Partir un elemento por la mitad.
        let (t, c) = at("- uno| dos", '|');
        assert_eq!(on_enter(&t, c).unwrap().text, "- uno\n-  dos");
    }

    #[test]
    fn enter_on_empty_item_leaves_the_list() {
        let (t, c) = at("- uno\n- |", '|');
        let e = on_enter(&t, c).unwrap();
        assert_eq!(e.text, "- uno\n");
        assert_eq!(e.sel_start, 6);
        let (t, c) = at("- [ ] |", '|');
        assert_eq!(on_enter(&t, c).unwrap().text, "");
    }

    #[test]
    fn enter_is_normal_elsewhere() {
        for s in ["párrafo|", "```\n- en código|\n```", "-sin espacio|", "|- al principio"] {
            let (t, c) = at(s, '|');
            assert!(on_enter(&t, c).is_none(), "{s}");
        }
    }

    #[test]
    fn tab_indents_list_items() {
        let (t, c) = at("- uno\n- dos|", '|');
        let e = indent(&t, c, false).unwrap();
        assert_eq!(e.text, "- uno\n  - dos");
        assert_eq!(e.sel_start, c + 2);
        let back = indent(&e.text, e.sel_start, true).unwrap();
        assert_eq!(back.text, t);
        assert!(indent(&t, c, true).is_none(), "sin sangría que quitar");
        assert!(indent("texto", 2, false).is_none());
    }

    #[test]
    fn wrap_and_unwrap() {
        let e = toggle_wrap("hola mundo", 5, 10, "**");
        assert_eq!(e.text, "hola **mundo**");
        assert_eq!((e.sel_start, e.sel_end), (7, 12));
        let back = toggle_wrap(&e.text, e.sel_start, e.sel_end, "**");
        assert_eq!(back.text, "hola mundo");
        let inner = toggle_wrap("a *b* c", 2, 5, "*");
        assert_eq!(inner.text, "a b c");
        let empty = toggle_wrap("ab", 1, 1, "*");
        assert_eq!((empty.text.as_str(), empty.sel_start), ("a**b", 2));
        let ñ = toggle_wrap("año ñu", 4, 6, "~~");
        assert_eq!(ñ.text, "año ~~ñu~~");
    }

    #[test]
    fn link_selects_the_url() {
        let e = link("ver acá", 4, 7);
        assert_eq!(e.text, "ver [acá](url)");
        let sel: String = e.text.chars().skip(e.sel_start).take(e.sel_end - e.sel_start).collect();
        assert_eq!(sel, "url");
    }

    proptest::proptest! {
        #[test]
        fn never_panics(text in "(\\PC|- |> |1\\. |\\[ \\] |```|\n|  ){0,60}", c in 0usize..80, d in 0usize..80) {
            let n = text.chars().count();
            let (c, d) = (c.min(n), d.min(n));
            let _ = on_enter(&text, c);
            let _ = indent(&text, c, false);
            let _ = indent(&text, c, true);
            let e = toggle_wrap(&text, c, d, "**");
            proptest::prop_assert!(e.sel_end <= e.text.chars().count());
            for e in [
                set_line_kind(&text, c, d, LineKind::Ordered),
                set_line_kind(&text, c, d, LineKind::Heading(2)),
                toggle_quote(&text, c, d),
                toggle_code_block(&text, c, d),
                indent_lines(&text, c, d, false),
            ].into_iter().flatten() {
                proptest::prop_assert!(e.sel_start.max(e.sel_end) <= e.text.chars().count());
            }
            let l = link(&text, c, d);
            proptest::prop_assert!(l.sel_end <= l.text.chars().count());
        }
    }
}
