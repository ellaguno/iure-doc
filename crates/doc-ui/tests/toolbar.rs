//! La barra de formato sobre el editor, con clics de verdad: el foco y la selección no se pierden.

use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{Id, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type H = Harness<'static, String>;

fn id() -> Id {
    Id::unique("barra")
}

fn harness(text: &str) -> H {
    iurefficient_ui::lang::set_lang(iurefficient_ui::lang::Lang::Es);
    let mut h = Harness::builder().with_size(egui::vec2(900.0, 700.0)).build_ui_state(
        |ui, text: &mut String| {
            let mut act = None;
            ui.horizontal_wrapped(|ui| act = iure_doc_ui::toolbar::tools(ui, iure_doc_ui::toolbar::FULL));
            if let Some(iure_doc_ui::toolbar::Pressed::Edit(e)) = act {
                iure_doc_ui::apply_external(ui.ctx(), id(), text, e);
            }
            iure_doc_ui::show_blocks(ui, id(), text, "Escribe");
        },
        text.to_string(),
    );
    h.run_steps(4);
    h
}

/// Selecciona `a..b` (caracteres) en el bloque `n` (de 1 en adelante); iguales: el cursor.
fn caret(h: &mut H, n: usize, a: usize, b: usize) {
    h.get_by_label(&format!("Bloque {n}")).focus();
    h.run_steps(4);
    let ctx = h.ctx.clone();
    let Some(fid) = ctx.memory(|m| m.focused()) else { panic!("sin foco") };
    let mut st = TextEditState::load(&ctx, fid).unwrap_or_default();
    st.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(a), CCursor::new(b))));
    st.store(&ctx, fid);
    h.run_steps(4);
}

fn press(h: &mut H, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
}

fn typed(h: &mut H, t: &str) {
    h.event(egui::Event::Text(t.into()));
    h.run_steps(4);
}

fn key(h: &mut H, k: Key) {
    h.key_press(k);
    h.run_steps(4);
}

fn chord(h: &mut H, m: Modifiers, k: Key) {
    h.key_press_modifiers(m, k);
    h.run_steps(4);
}

fn select_all(h: &mut H) {
    caret(h, 1, 0, 0);
    chord(h, Modifiers::COMMAND, Key::A);
}

/// Lo seleccionado, como texto.
fn selected(h: &H) -> String {
    let (a, b) = iure_doc_ui::selection(&h.ctx, id(), h.state()).unwrap_or((0, 0));
    h.state().chars().skip(a).take(b - a).collect()
}

/// Regresión (dueño 2026-12-28): con varios párrafos elegidos, la lista solo se ponía en el primero
/// y se perdía la selección.
#[test]
fn lists_apply_to_every_selected_paragraph_and_keep_the_selection() {
    for (label, want) in [
        ("Lista numerada", "1. uno\n\n2. dos\n\n3. tres\n"),
        ("Lista con viñetas", "- uno\n\n- dos\n\n- tres\n"),
        ("Lista de tareas", "- [ ] uno\n\n- [ ] dos\n\n- [ ] tres\n"),
        ("Título 2", "## uno\n\n## dos\n\n## tres\n"),
        ("Cita", "> uno\n>\n> dos\n>\n> tres\n"),
        ("Negrita (Ctrl+B)", "**uno**\n\n**dos**\n\n**tres**\n"),
        ("Tachado", "~~uno~~\n\n~~dos~~\n\n~~tres~~\n"),
    ] {
        let t = "uno\n\ndos\n\ntres\n";
        let mut h = harness(t);
        select_all(&mut h);
        press(&mut h, label);
        assert_eq!(h.state(), want, "{label}");
        assert!(selected(&h).contains("uno") && selected(&h).contains("tres"), "{label}: {:?}", selected(&h));
        press(&mut h, label);
        assert_eq!(h.state(), t, "{label}: otra vez, se quita");
        press(&mut h, "Deshacer (Ctrl+Z)");
        assert_eq!(h.state(), want, "{label}: deshacer");
    }
    // Líneas seguidas (un solo bloque).
    let mut h = harness("uno\ndos\ntres\n");
    caret(&mut h, 1, 0, 12);
    press(&mut h, "Lista numerada");
    assert_eq!(h.state(), "1. uno\n2. dos\n3. tres\n");
    // Y de un tipo a otro, sin volver a seleccionar.
    press(&mut h, "Lista con viñetas");
    assert_eq!(h.state(), "- uno\n- dos\n- tres\n");
}

/// Regresión (dueño 2026-12-28): en un renglón en blanco, el botón actuaba en el párrafo de al lado y
/// el cursor se iba; hay que poder seguir escribiendo.
#[test]
fn buttons_on_a_blank_line_leave_the_cursor_ready_to_type() {
    for (label, mark) in [
        ("Lista con viñetas", "- "),
        ("Lista numerada", "1. "),
        ("Lista de tareas", "- [ ] "),
        ("Título 1", "# "),
        ("Cita", "> "),
    ] {
        // Documento vacío.
        let mut h = harness("");
        caret(&mut h, 1, 0, 0);
        press(&mut h, label);
        typed(&mut h, "X");
        assert_eq!(h.state().trim_end(), format!("{mark}X"), "{label}: vacío");
        // Un renglón nuevo entre dos párrafos, y al final.
        let mut h = harness("uno\n\ntres\n");
        caret(&mut h, 1, 3, 3);
        key(&mut h, Key::Enter);
        press(&mut h, label);
        typed(&mut h, "X");
        assert_eq!(h.state(), &format!("uno\n\n{mark}X\n\ntres\n"), "{label}: en medio");
        let mut h = harness("uno");
        caret(&mut h, 1, 3, 3);
        key(&mut h, Key::Enter);
        press(&mut h, label);
        typed(&mut h, "X");
        assert_eq!(h.state().trim_end(), format!("uno\n\n{mark}X"), "{label}: al final");
    }
    for (label, want) in [
        ("Negrita (Ctrl+B)", "uno\n\n**X**\n"),
        ("Cursiva (Ctrl+I)", "uno\n\n*X*\n"),
        ("Código en línea", "uno\n\n`X`\n"),
    ] {
        let mut h = harness("uno");
        caret(&mut h, 1, 3, 3);
        key(&mut h, Key::Enter);
        press(&mut h, label);
        typed(&mut h, "X");
        assert_eq!(h.state(), want, "{label}");
    }
}

/// Intro y Tab en una lista recién hecha con la barra: subnivel, no renglón nuevo ni otro control.
#[test]
fn enter_and_tab_after_the_button_nest_the_item() {
    let mut h = harness("");
    caret(&mut h, 1, 0, 0);
    press(&mut h, "Lista numerada");
    typed(&mut h, "uno");
    key(&mut h, Key::Enter);
    key(&mut h, Key::Tab);
    typed(&mut h, "dos");
    assert_eq!(h.state(), "1. uno\n   1. dos");
    // Otro Tab no cambia nada (ni mete un tabulador), y se sigue escribiendo ahí.
    key(&mut h, Key::Tab);
    typed(&mut h, "X");
    assert_eq!(h.state(), "1. uno\n   1. dosX");
    // Intro, Intro: sube un nivel.
    key(&mut h, Key::Enter);
    key(&mut h, Key::Enter);
    typed(&mut h, "tres");
    assert_eq!(h.state(), "1. uno\n   1. dosX\n2. tres");
}

#[test]
fn tab_and_shortcuts_act_on_a_selection_across_blocks() {
    let mut h = harness("uno\n\ndos\n\ntres\n");
    select_all(&mut h);
    chord(&mut h, Modifiers { shift: true, ..Modifiers::COMMAND }, Key::Num8);
    assert_eq!(h.state(), "- uno\n\n- dos\n\n- tres\n");
    let mut h = harness("uno\n\ndos\n");
    select_all(&mut h);
    chord(&mut h, Modifiers::COMMAND, Key::B);
    assert_eq!(h.state(), "**uno**\n\n**dos**\n");
    key(&mut h, Key::Tab);
    assert_eq!(h.state(), "**uno**\n\n**dos**\n", "Tab no borra lo elegido ni mete tabuladores");
}

/// Un botón que no cambia nada devuelve el foco y la selección.
#[test]
fn a_button_that_changes_nothing_gives_the_focus_back() {
    let mut h = harness("uno dos");
    caret(&mut h, 1, 4, 7);
    press(&mut h, "Rehacer (Ctrl+Mayús+Z)");
    typed(&mut h, "X");
    assert_eq!(h.state(), "uno X");
}

/// La tabla, la regla y el diagrama van en su propio párrafo, sin partir la palabra del cursor; y se
/// sigue escribiendo donde toca.
#[test]
fn inserted_blocks_do_not_split_the_text() {
    let mut h = harness("Hola mundo\n\nfin\n");
    caret(&mut h, 1, 6, 6);
    press(&mut h, "Línea horizontal");
    typed(&mut h, "X");
    assert_eq!(h.state(), "Hola mundo\n\n---\n\nX\n\nfin\n");
    let mut h = harness("Hola mundo\n\nfin\n");
    caret(&mut h, 1, 6, 6);
    press(&mut h, "Tabla");
    typed(&mut h, "Nombre");
    let t = h.state().clone();
    assert!(t.starts_with("Hola mundo\n\n| Nombre") && t.contains("| Columna 2 |") && t.ends_with("|\n\nfin\n"), "{t}");
    let mut h = harness("- a\n- b\n");
    caret(&mut h, 1, 3, 3);
    press(&mut h, "Diagrama (Mermaid)");
    assert!(h.state().starts_with("- a\n- b\n\n```mermaid\n"), "tras la lista: {}", h.state());
    // En un documento vacío.
    let mut h = harness("");
    caret(&mut h, 1, 0, 0);
    press(&mut h, "Línea horizontal");
    typed(&mut h, "X");
    assert_eq!(h.state(), "---\n\nX\n");
}

#[test]
fn code_block_button_wraps_the_selection_or_opens_one() {
    let mut h = harness("uno\n\ndos\n\ntres\n");
    select_all(&mut h);
    press(&mut h, "Bloque de código");
    assert_eq!(h.state(), "```\nuno\n\ndos\n\ntres\n```\n");
    press(&mut h, "Bloque de código");
    assert_eq!(h.state(), "uno\n\ndos\n\ntres\n");
    let mut h = harness("uno\n\ndos\n");
    caret(&mut h, 1, 3, 3);
    key(&mut h, Key::Enter);
    press(&mut h, "Bloque de código");
    typed(&mut h, "x = 1");
    assert_eq!(h.state(), "uno\n\n```\nx = 1\n```\n\ndos\n");
    let mut h = harness("- a\n");
    caret(&mut h, 1, 3, 3);
    press(&mut h, "Bloque de código");
    typed(&mut h, "x");
    assert_eq!(h.state(), "- a\n\n```\nx\n```\n");
}

/// Los colores: el menú se lleva el foco, pero no la selección.
#[test]
fn colors_paint_the_selection_even_across_paragraphs() {
    let mut h = harness("uno\n\ndos\n");
    select_all(&mut h);
    press(&mut h, "Color del texto");
    press(&mut h, "#FF0000");
    let c = |t: &str| format!("<span style=\"color: #FF0000\">{t}</span>");
    assert_eq!(h.state(), &format!("{}\n\n{}\n", c("uno"), c("dos")));
    press(&mut h, "Color del texto");
    press(&mut h, "Sin color");
    assert_eq!(h.state(), "uno\n\ndos\n");
    // Sin selección: lo que se escriba.
    let mut h = harness("uno ");
    caret(&mut h, 1, 4, 4);
    press(&mut h, "Color del texto");
    press(&mut h, "#FF0000");
    typed(&mut h, "x");
    typed(&mut h, "y");
    assert_eq!(h.state(), &format!("uno {}", c("xy")));
}

/// En una celda de tabla, el formato va a la celda (antes, al último párrafo donde estuvo el cursor).
#[test]
fn formatting_in_a_table_cell_stays_in_the_cell() {
    let mut h = harness("uno\n\n| a | b |\n| --- | --- |\n| hola | y |\n");
    caret(&mut h, 1, 0, 3);
    h.get_by_label("Fila 2, columna 1").focus();
    h.run_steps(4);
    chord(&mut h, Modifiers::COMMAND, Key::A);
    press(&mut h, "Negrita (Ctrl+B)");
    assert!(h.state().starts_with("uno\n\n") && h.state().contains("| **hola** |"), "{}", h.state());
    typed(&mut h, "X");
    assert!(h.state().contains("| **X** "), "el foco y la selección siguen en la celda: {}", h.state());
    let before = h.state().clone();
    press(&mut h, "Lista numerada");
    assert_eq!(h.state(), &before, "una celda no lleva listas");
}

/// El enlace: su emergente se queda con el foco para escribir la dirección.
#[test]
fn the_link_button_asks_for_the_address() {
    for across in [false, true] {
        let mut h = harness("uno\n\ndos\n");
        if across {
            select_all(&mut h);
        } else {
            caret(&mut h, 1, 0, 3);
        }
        press(&mut h, "Enlace");
        typed(&mut h, "https://x.mx");
        key(&mut h, Key::Enter);
        assert_eq!(h.state(), "[uno](https://x.mx)\n\ndos\n", "{across}");
    }
}

/// Un clic en el documento sí quita la selección entre bloques.
#[test]
fn a_click_on_the_document_clears_the_selection() {
    let mut h = harness("uno\n\ndos\n");
    select_all(&mut h);
    assert!(!selected(&h).is_empty());
    h.get_by_label("Bloque 1").click();
    h.run_steps(4);
    assert_eq!(selected(&h), "");
    typed(&mut h, "X");
    assert!(h.state().contains("dos") && h.state().contains("uno"), "{}", h.state());
}

/// Texto que llega de fuera (dictado) en un párrafo recién abierto: en él, no pegado al de al lado.
#[test]
fn dictation_goes_to_the_new_paragraph() {
    let mut h = harness("uno\n\ntres\n");
    caret(&mut h, 1, 3, 3);
    key(&mut h, Key::Enter);
    let ctx = h.ctx.clone();
    for t in ["dos", "\n\n", "y más"] {
        iure_doc_ui::apply_external(&ctx, id(), h.state_mut(), iure_doc_ui::ExternalEdit::Insert(t.into()));
        h.run_steps(4);
    }
    assert_eq!(h.state(), "uno\n\ndos\n\ny más\n\ntres\n");
}
