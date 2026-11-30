fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        // Yerel model süreci: daemon aynı binary'yi bu argümanla başlatır.
        Some("engine-worker") => translate::engine_worker::run(),
        Some("tray") => translate::tray::run(&args[1..]),
        Some("ocr-cli") => translate::ocr_cli::run(&args[1..]),
        _ => translate::cli::run(args),
    };
    std::process::exit(code);
}
