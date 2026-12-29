fn main() {
    if let Err(e) = sng::cli::main(std::env::args().skip(1).collect()) {
        eprintln!("sng: {e:#}");
        std::process::exit(1);
    }
}
