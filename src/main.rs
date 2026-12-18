//! Entry point. Mirrors Python `main()` / `_self_test()`: handle `--self-test`,
//! take the single-instance lock, load config + languages, then start the tray.

use basalt_manager::{config, i18n, lock, paths, sudo};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--self-test") {
        self_test();
        return;
    }

    // Single-instance lock (both current and legacy paths).
    let _lock = match lock::acquire() {
        Some(l) => l,
        None => {
            // Another copy owns the tray. The full "which file is running"
            // notice is shown by the UI layer; for now just report and exit.
            if let Some(other) = lock::running_instance_script() {
                eprintln!("basalt-manager is already running from: {other}");
            }
            std::process::exit(0);
        }
    };

    let cfg = config::Config::load();
    i18n::load_languages(Some(&cfg));
    let _lang = i18n::set_language(&cfg.lang, Some(&cfg));

    // TODO(ui): start tray + event loop.
    println!(
        "basalt-manager {} started (config: {})",
        paths::APP_VERSION,
        paths::config_path().display()
    );
    let _ = sudo::make_sudo_password_salt();

    // Keep the process alive for the tray; placeholder loop.
    run_tray(cfg);
}

fn run_tray(cfg: config::Config) {
    // Placeholder: block until Ctrl-C. Real implementation uses tray-icon + egui.
    println!("launch_mode={} service={} models_dir={}", cfg.launch_mode, cfg.service, cfg.models_dir);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

fn self_test() {
    println!("app={}/{}", paths::APP_NAME, paths::APP_VERSION);
    println!("program={}", lock::own_program_path());
    println!("config={}", paths::config_path().display());
    println!("partial_registry={}", paths::partial_sources_path().display());
    println!("lock={}", paths::app_lock_path().display());

    let cfg = config::Config::load();
    i18n::load_languages(Some(&cfg));
    let code = i18n::set_language(&cfg.lang, Some(&cfg));
    let codes: Vec<String> = i18n::available_languages().into_iter().map(|(c, _)| c).collect();
    println!(
        "locales: langs={} ({}) dir={}",
        codes.len(),
        codes.join(","),
        cfg.locales_dir
    );
    println!("active_lang={code}");
    if codes.len() < 2 {
        eprintln!("translation catalog is empty — only 'en' was found");
        std::process::exit(1);
    }
    // Sanity: hashing + formatting helpers work.
    let salt = sudo::make_sudo_password_salt();
    assert_eq!(salt.len(), 32);
    let h = sudo::sudo_password_hash("pw", &salt);
    assert_eq!(h.len(), 64);
    println!("self-test OK");
}
