fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // /proc/self/exe ile başlatılınca süreç adı "exe" olur; görev yöneticisinde rol görünsün.
    translate::platform::set_process_name(match args.first().map(String::as_str) {
        Some("engine-worker") => c"translate-engine",
        Some("tray") => c"translate-tray",
        Some("ocr-cli") => c"translate-ocr",
        _ => c"translate-cli",
    });
    let code = match args.first().map(String::as_str) {
        // Yerel model süreci: daemon aynı binary'yi bu argümanla başlatır.
        Some("engine-worker") => translate::engine_worker::run(),
        Some("tray") => translate::tray::run(&args[1..]),
        Some("ocr-cli") => translate::ocr_cli::run(&args[1..]),
        _ => translate::cli::run(args),
    };
    std::process::exit(code);
}
