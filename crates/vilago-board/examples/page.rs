//! Prints the Tasks app's page with its parts put in (#1598), the page the
//! card is built from: what `test/*.test.mjs` and `test/render.sh` take as
//! `BOARD_PAGE`.
fn main() {
    print!("{}", vilago_board::index_html());
}
