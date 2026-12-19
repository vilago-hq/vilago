fn main() -> std::io::Result<()> {
    // The handoff wire format's golden identity key: a card built for a look,
    // not for an install.
    let b = vilago_board::card(
        "JUO5L/EJVRFHatyDadtt3JM2ZaEZeN2hQE7hBmypVZ0=",
        false,
        false,
        "",
    )
    .map_err(std::io::Error::other)?;
    eprintln!("card bytes: {}", b.len());
    std::fs::write("/tmp/board.xdc", &b)
}
