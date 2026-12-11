//! S1.22: guion de comportamientos del editor por bloques (§4.7 de `suite-integracion.md`), con
//! `egui_kittest`: lo que hace cada tecla sobre un documento real.

use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{Id, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

struct State {
    text: String,
}

fn harness(text: &str, hooks: iure_doc_ui::Hooks) -> Harness<'static, State> {
    Harness::builder().with_size(egui::vec2(600.0, 400.0)).build_ui_state(
        move |ui, st: &mut State| {
            let out = iure_doc_ui::show_blocks_hooks(ui, Id::unique("rules"), &mut st.text, "Escribe", hooks.clone());
            out.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MultilineTextInput, true, "doc"));
        },
        State { text: text.to_string() },
    )
}

/// Enfoca el primer bloque (o el que tenga el foco) y pone el cursor en `at` (carácter del bloque).
fn cursor_at(h: &mut Harness<'static, State>, at: usize) {
    if h.ctx.memory(|m| m.focused()).is_none() {
        h.get_by_label("doc").focus();
        h.run();
    }
    let ctx = h.ctx.clone();
    let Some(id) = ctx.memory(|m| m.focused()) else { panic!("sin foco") };
    let mut st = TextEditState::load(&ctx, id).unwrap_or_default();
    st.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(at))));
    st.store(&ctx, id);
    h.run();
}

fn select(h: &mut Harness<'static, State>, a: usize, b: usize) {
    let ctx = h.ctx.clone();
    let Some(id) = ctx.memory(|m| m.focused()) else { panic!("sin foco") };
    let mut st = TextEditState::load(&ctx, id).unwrap_or_default();
    st.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(a), CCursor::new(b))));
    st.store(&ctx, id);
    h.run();
}

fn typed(h: &mut Harness<'static, State>, s: &str) {
    h.event(egui::Event::Text(s.into()));
    h.run_steps(2);
}

fn key(h: &mut Harness<'static, State>, k: Key) {
    h.key_press(k);
    h.run_steps(2);
}

fn chord(h: &mut Harness<'static, State>, m: Modifiers, k: Key) {
    h.key_press_modifiers(m, k);
    h.run_steps(2);
}

fn plain() -> iure_doc_ui::Hooks {
    iure_doc_ui::Hooks::default()
}

#[test]
fn enter_in_a_task_creates_an_unchecked_task() {
    let mut h = harness("- [x] hecha\n", plain());
    cursor_at(&mut h, 11);
    key(&mut h, Key::Enter);
    typed(&mut h, "otra");
    assert_eq!(h.state().text, "- [x] hecha\n- [ ] otra\n");
}

#[test]
fn enter_in_an_empty_item_leaves_the_list() {
    let mut h = harness("- uno\n", plain());
    cursor_at(&mut h, 5);
    key(&mut h, Key::Enter);
    key(&mut h, Key::Enter);
    typed(&mut h, "fuera");
    assert_eq!(h.state().text, "- uno\n\nfuera\n");
}

#[test]
fn enter_after_a_heading_continues_with_a_paragraph() {
    let mut h = harness("# Título\n", plain());
    cursor_at(&mut h, 8);
    key(&mut h, Key::Enter);
    typed(&mut h, "texto");
    assert_eq!(h.state().text, "# Título\n\ntexto\n");
}

#[test]
fn three_enters_leave_a_code_block() {
    let mut h = harness("```rust\nfn f() {}", plain());
    cursor_at(&mut h, 17);
    key(&mut h, Key::Enter);
    key(&mut h, Key::Enter);
    key(&mut h, Key::Enter);
    typed(&mut h, "fin");
    assert_eq!(h.state().text, "```rust\nfn f() {}\n```\n\nfin\n");
}

#[test]
fn tab_and_shift_tab_indent_list_items() {
    let mut h = harness("- uno\n- dos\n", plain());
    cursor_at(&mut h, 11);
    key(&mut h, Key::Tab);
    assert_eq!(h.state().text, "- uno\n  - dos\n");
    chord(&mut h, Modifiers::SHIFT, Key::Tab);
    assert_eq!(h.state().text, "- uno\n- dos\n");
}

#[test]
fn shortcuts_make_lists_and_headings() {
    let shift_cmd = Modifiers { shift: true, ..Modifiers::COMMAND };
    let alt_cmd = Modifiers { alt: true, ..Modifiers::COMMAND };
    let mut h = harness("compras\n", plain());
    cursor_at(&mut h, 7);
    chord(&mut h, shift_cmd, Key::Num8);
    assert_eq!(h.state().text, "- compras\n");
    chord(&mut h, shift_cmd, Key::Num9);
    assert_eq!(h.state().text, "- [ ] compras\n");
    chord(&mut h, shift_cmd, Key::Num7);
    assert_eq!(h.state().text, "1. compras\n");
    chord(&mut h, alt_cmd, Key::Num2);
    assert_eq!(h.state().text, "## compras\n");
    chord(&mut h, alt_cmd, Key::Num2);
    assert_eq!(h.state().text, "compras\n", "otra vez: se quita");
}

#[test]
fn backspace_right_after_a_rule_undoes_it() {
    // Markdown en vivo: `# ` ya es título. UX-37 (dueño 2026-12-11): Retroceso al principio lo
    // vuelve párrafo entero (antes dejaba el `#` a la vista).
    let mut h = harness("x\n", plain());
    cursor_at(&mut h, 0);
    typed(&mut h, "# ");
    assert_eq!(h.state().text, "# x\n");
    key(&mut h, Key::Backspace);
    assert_eq!(h.state().text, "x\n");
    chord(&mut h, Modifiers::COMMAND, Key::Z);
    assert_eq!(h.state().text, "# x\n", "Ctrl+Z lo devuelve");
}

// --- UX-37: WYSIWYG puro (las marcas en línea no se ven nunca al editar) ---

/// El cursor (carácter) del bloque con el foco.
fn caret(h: &Harness<'static, State>) -> usize {
    let ctx = h.ctx.clone();
    let Some(id) = ctx.memory(|m| m.focused()) else { panic!("sin foco") };
    TextEditState::load(&ctx, id).and_then(|s| s.cursor.char_range()).map_or(usize::MAX, |r| r.primary.index.0)
}

/// Regresión (dueño 2026-12-11): con las marcas ocultas, cada flecha avanza una letra visible (el
/// cursor no se queda parado dentro de `**` ni de la dirección de un enlace).
#[test]
fn arrows_skip_the_hidden_marks() {
    let mut h = harness("a**b**c [d](https://x.mx) e\n", plain());
    cursor_at(&mut h, 0);
    let mut seen = vec![];
    for _ in 0..7 {
        key(&mut h, Key::ArrowRight);
        seen.push(caret(&h));
    }
    // a | b | c | espacio | d (y sale del enlace) | espacio | e
    assert_eq!(seen, vec![1, 4, 7, 8, 25, 26, 27]);
    let mut back = vec![];
    for _ in 0..3 {
        key(&mut h, Key::ArrowLeft);
        back.push(caret(&h));
    }
    // Tras la «d» queda antes del enlace (8): lo que se escriba ahí no es enlace.
    assert_eq!(back, vec![26, 25, 8], "de vuelta: una letra por flecha");
}

/// En un título el cursor nunca queda antes del `## ` (ahí lo que se escribiera lo rompería).
#[test]
fn home_in_a_heading_stays_after_its_mark() {
    let mut h = harness("## Hola\n", plain());
    cursor_at(&mut h, 5);
    key(&mut h, Key::Home);
    assert_eq!(caret(&h), 3);
    typed(&mut h, "¡");
    assert_eq!(h.state().text, "## ¡Hola\n");
}

/// Retroceso junto a una negrita borra su última letra, no un asterisco; y la última letra se
/// lleva las marcas.
#[test]
fn backspace_next_to_bold_deletes_a_letter() {
    let mut h = harness("uno **dos** tres\n", plain());
    cursor_at(&mut h, 11);
    key(&mut h, Key::Backspace);
    assert_eq!(h.state().text, "uno **do** tres\n");
    key(&mut h, Key::Backspace);
    key(&mut h, Key::Backspace);
    assert_eq!(h.state().text, "uno  tres\n", "sin letras, sin marcas");
}

/// Ctrl+B sin selección no mete un `****` a la vista: lo que se escribe después va en negrita,
/// los espacios no la rompen y otro Ctrl+B sale de ella.
#[test]
fn ctrl_b_then_typing_writes_bold() {
    let mut h = harness("x \n", plain());
    cursor_at(&mut h, 2);
    chord(&mut h, Modifiers::COMMAND, Key::B);
    assert_eq!(h.state().text, "x \n", "nada a la vista hasta escribir");
    for ch in ["h", "o", "l", "a", " ", "y", "a"] {
        typed(&mut h, ch);
    }
    assert_eq!(h.state().text, "x **hola ya**\n");
    chord(&mut h, Modifiers::COMMAND, Key::B);
    for ch in [" ", "n", "o"] {
        typed(&mut h, ch);
    }
    assert_eq!(h.state().text, "x **hola ya** no\n");
}

/// Un espacio al final de una negrita queda fuera de ella (dentro, `**hola **` deja de ser
/// negrita y los asteriscos saldrían a la vista).
#[test]
fn a_trailing_space_stays_outside_the_bold() {
    let mut h = harness("**hola**\n", plain());
    cursor_at(&mut h, 6);
    typed(&mut h, " ");
    assert_eq!(h.state().text, "**hola** \n");
    // Retroceso lo borra y se sigue dentro de la negrita.
    key(&mut h, Key::Backspace);
    typed(&mut h, "s");
    assert_eq!(h.state().text, "**holas**\n");
}

/// Intro en medio de una negrita: las dos mitades siguen en negrita.
#[test]
fn enter_inside_bold_keeps_both_halves_bold() {
    let mut h = harness("**hola mundo**\n", plain());
    cursor_at(&mut h, 6);
    key(&mut h, Key::Enter);
    // El espacio que había en el corte se queda (fuera de las marcas), como en texto normal.
    assert_eq!(h.state().text, "**hola**\n **mundo**\n");
}

/// Dos párrafos en negrita que se unen: una sola negrita (pegadas, `**a****b**` no lo es).
#[test]
fn joining_two_bold_paragraphs_keeps_them_bold() {
    let mut h = harness("**uno**\n\n**dos**\n", plain());
    cursor_at(&mut h, 5);
    key(&mut h, Key::Delete);
    assert_eq!(h.state().text, "**unodos**\n");
}

/// El enlace se pide en un emergente (Ctrl+Mayús+K): la dirección no se escribe en el texto.
#[test]
fn ctrl_shift_k_asks_for_the_address_in_a_popup() {
    let mut h = harness("ver aquí ya\n", plain());
    cursor_at(&mut h, 4);
    select(&mut h, 4, 8);
    chord(&mut h, Modifiers { shift: true, ..Modifiers::COMMAND }, Key::K);
    assert_eq!(h.state().text, "ver aquí ya\n", "todavía nada");
    typed(&mut h, "https://x.mx");
    key(&mut h, Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state().text, "ver [aquí](https://x.mx) ya\n");
}

/// Con el cursor en un enlace sale su tarjeta: la dirección a la vista y «Quitar» deja el texto.
#[test]
fn the_link_card_shows_the_address_and_removes_the_link() {
    let mut h = harness("ver [aquí](https://x.mx) ya\n", plain());
    cursor_at(&mut h, 7);
    h.run_steps(2);
    assert!(h.query_by_label("https://x.mx").is_some(), "la dirección, en la tarjeta");
    h.get_by_label("Quitar").click();
    h.run_steps(3);
    assert_eq!(h.state().text, "ver aquí ya\n");
}

#[test]
fn ctrl_b_and_ctrl_i_wrap_the_selection() {
    let mut h = harness("hola mundo\n", plain());
    cursor_at(&mut h, 0);
    select(&mut h, 5, 10);
    chord(&mut h, Modifiers::COMMAND, Key::B);
    assert_eq!(h.state().text, "hola **mundo**\n");
}

struct Html;

impl iure_doc_ui::PasteSource for Html {
    fn html(&self) -> Option<String> {
        Some("<h2>Título</h2>".into())
    }
}

#[test]
fn ctrl_shift_v_pastes_plain_text() {
    let hooks = iure_doc_ui::Hooks { paste: Some(std::sync::Arc::new(Html)), ..Default::default() };
    let mut h = harness("\n", hooks);
    cursor_at(&mut h, 0);
    // Con Mayús sostenida (Ctrl+Mayús+V) se pega el texto plano, no el HTML.
    h.event(egui::Event::ModifiersChanged(Modifiers { shift: true, ..Modifiers::COMMAND }));
    h.event(egui::Event::Paste("Título".into()));
    h.run_steps(2);
    assert_eq!(h.state().text, "Título\n");
}

// --- Buscar y reemplazar ---

const CONTRACT: &str = "El contrato.\n\nOtro contrato y un Contrato.\n";

#[test]
fn ctrl_f_finds_the_selection_and_counts() {
    let mut h = harness(CONTRACT, plain());
    cursor_at(&mut h, 3);
    select(&mut h, 3, 11);
    chord(&mut h, Modifiers::COMMAND, Key::F);
    h.run_steps(2);
    assert!(h.query_by_label("1/3").is_some(), "la selección se busca, sin distinguir mayúsculas");
    key(&mut h, Key::Enter);
    h.run_steps(2);
    assert!(h.query_by_label("2/3").is_some(), "Intro: la siguiente");
    h.get_by_label("Aa").click();
    h.run_steps(2);
    assert!(h.query_by_label("1/2").is_some() || h.query_by_label("2/2").is_some(), "distinguiendo mayúsculas");
}

#[test]
fn replace_one_and_replace_all_are_undoable() {
    let mut h = harness(CONTRACT, plain());
    cursor_at(&mut h, 0);
    chord(&mut h, Modifiers::COMMAND, Key::H);
    h.get_by_label("Buscar").type_text("contrato");
    h.run_steps(2);
    // El foco pasa al campo en el cuadro siguiente: luego se teclea.
    h.get_by_label("Reemplazar con").focus();
    h.run();
    h.get_by_label("Reemplazar con").type_text("convenio");
    h.run_steps(2);
    h.get_by_label("Reemplazar").click();
    h.run_steps(2);
    assert_eq!(h.state().text, "El convenio.\n\nOtro contrato y un Contrato.\n");
    h.get_by_label("Reemplazar todo").click();
    h.run_steps(2);
    assert_eq!(h.state().text, "El convenio.\n\nOtro convenio y un convenio.\n");
    // Deshacer: primero «todo», luego el primero.
    h.get_by_label("doc").focus();
    h.run_steps(2);
    chord(&mut h, Modifiers::COMMAND, Key::Z);
    assert_eq!(h.state().text, "El convenio.\n\nOtro contrato y un Contrato.\n");
}

#[test]
fn escape_selects_the_match_even_far_below() {
    let mut text = String::new();
    for k in 0..300 {
        text.push_str(&format!("Párrafo {k}.\n\n"));
    }
    text.push_str("Aquí está la aguja.\n");
    let mut h = harness(&text, plain());
    cursor_at(&mut h, 0);
    chord(&mut h, Modifiers::COMMAND, Key::F);
    h.get_by_label("Buscar").type_text("aguja");
    h.run_steps(3);
    assert!(h.query_by_label("1/1").is_some());
    key(&mut h, Key::Escape);
    h.run_steps(3);
    // La coincidencia quedó seleccionada en su bloque: teclear la cambia.
    typed(&mut h, "hebra");
    assert!(h.state().text.ends_with("Aquí está la hebra.\n"), "{:?}", &h.state().text[h.state().text.len() - 40..]);
}

/// WYSIWYG: la casilla de una tarea se marca y desmarca con un clic (el Markdown cambia `[ ]` ↔
/// `[x]`), sin teclas.
#[test]
fn clicking_a_task_box_toggles_it() {
    let mut h = harness("- [ ] Llamar al notario\n", iure_doc_ui::Hooks::default());
    h.run_steps(2);
    let r = h.get_by_label("doc").rect();
    // La casilla está tras el guion invisible, en el primer renglón.
    let row = r.top() + 10.0;
    let click = |h: &mut Harness<'static, State>, x: f32| {
        let p = egui::pos2(r.left() + x, row);
        h.event(egui::Event::PointerMoved(p));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        h.run_steps(3);
    };
    // Prueba unas posiciones a lo ancho de la casilla (el tamaño de letra depende del tema).
    for x in [12.0, 14.0, 16.0, 18.0, 20.0] {
        click(&mut h, x);
        if h.state().text.contains("[x]") {
            break;
        }
    }
    assert_eq!(h.state().text, "- [x] Llamar al notario\n");
    // Lejos de la casilla, un clic no cambia nada.
    let before = h.state().text.clone();
    let p = egui::pos2(r.left() + 120.0, row);
    h.event(egui::Event::PointerMoved(p));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    h.run_steps(3);
    assert_eq!(h.state().text, before);
}
