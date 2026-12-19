//! **The Tasks app's Setup table lists what the harness takes** (#591; the
//! Tasks app's since #805). Moved here from the key card's crate when it was
//! deleted (#1578): the check was always on this page.

/// The kinds a page's `PROVIDERS` table lists: the lines at the table's own
/// indentation that open an object, `openrouter: {` or `'ollama-cloud': {`,
/// sorted.
fn table_of(page: &str) -> Vec<String> {
    let table = page
        .split_once("const PROVIDERS = {")
        .expect("the page's PROVIDERS table")
        .1;
    let table = &table[..table.find("\n  };").expect("the end of the table")];
    let mut on_page: Vec<String> = table
        .lines()
        .filter_map(|l| l.strip_prefix("    "))
        .filter(|l| !l.starts_with(' ') && l.trim_end().ends_with(": {"))
        .map(|l| {
            l.trim_end()
                .trim_end_matches(": {")
                .trim_matches('\'')
                .to_string()
        })
        .collect();
    on_page.sort();
    on_page
}

/// What the harness takes: `PROVIDER_KINDS` and `CAPABILITY_KINDS`, sorted.
fn taken() -> Vec<String> {
    let mut taken: Vec<String> = vilago_core::keycards::PROVIDER_KINDS
        .iter()
        .map(|k| k.kind.to_string())
        .chain(
            vilago_core::keycards::CAPABILITY_KINDS
                .iter()
                .map(|k| k.kind.to_string()),
        )
        .collect();
    taken.sort();
    taken
}

/// **The Tasks app's Setup table lists what the harness can add, and nothing
/// else** (#591). `PROVIDER_KINDS` and `CAPABILITY_KINDS` say what the
/// harness accepts; Setup's `PROVIDERS` says what it can open. Each side
/// refuses a kind it does not know, so a kind on one and not the other is a
/// flow that opens on nothing, or one the harness refuses after the person
/// has pasted a key.
#[test]
fn the_setup_table_lists_the_kinds_the_harness_takes() {
    let tasks_app = vilago_board::index_html();
    let on_page = table_of(tasks_app);
    assert_eq!(on_page, taken());
    assert!(on_page.len() >= 5, "the table was not read: {on_page:?}");
}
