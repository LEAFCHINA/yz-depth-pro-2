//! Dev-only preview harness for visually inspecting YZ Depth pro2 Win32 dialogs.
//! Usage (Windows):
//!   cargo run --example preview_dialogs -- --help --lang zh [--auto-close-ms 3000]
//!   cargo run --example preview_dialogs -- --progress --lang zh [--auto-close-ms 3000]
//!   cargo run --example preview_dialogs -- --confirm --lang zh [--auto-close-ms 3000]
//!   cargo run --example preview_dialogs -- --env-missing --lang zh [--auto-close-ms 3000]

#[cfg(windows)]
fn main() {
    use std::env;
    use std::path::Path;

    use depth_pro_2::i18n::Lang;
    use depth_pro_2::ipc::MissingCheckpoint;
    use depth_pro_2::ui::{
        DownloadProgressWindow, ProgressSnapshot, confirm_model_download_with_timeout,
        show_env_missing_dialog_with_timeout, show_help_dialog_with_timeout,
    };

    let args: Vec<String> = env::args().skip(1).collect();
    let mut mode = "help";
    let mut lang = Lang::ZhCn;
    let mut auto_close_ms: Option<u64> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" => mode = "help",
            "--progress" => mode = "progress",
            "--confirm" => mode = "confirm",
            "--env-missing" => mode = "env-missing",
            "--lang" => {
                if let Some(v) = args.get(i + 1)
                    && let Some(parsed) = Lang::parse_tag(v)
                {
                    lang = parsed;
                }
                i += 1;
            }
            "--auto-close-ms" => {
                if let Some(v) = args.get(i + 1)
                    && let Ok(ms) = v.parse::<u64>()
                {
                    auto_close_ms = Some(ms);
                }
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }

    match mode {
        "progress" => {
            let total = 1_335_872_000u64;
            let done = (total as f64 * 0.45) as u64;
            let snap = ProgressSnapshot {
                pct: 45,
                downloaded_bytes: done,
                total_bytes: total,
                speed_bps: 18.6 * 1024.0 * 1024.0,
                tier: "L".to_owned(),
                filename: "depthpro2-l-tegstu7fim.pt".to_owned(),
                models_dir: r"%LOCALAPPDATA%\BAE\YZDepthPro2\models".to_owned(),
                message: String::new(),
            };
            let w = DownloadProgressWindow::open(lang, snap, auto_close_ms);
            w.join();
        }
        "confirm" => {
            let missing = vec![
                MissingCheckpoint {
                    tier: "B".to_owned(),
                    filename: "depthpro2-b-xb7m9egktw.pt".to_owned(),
                    expected_bytes: 386_124_571,
                    url: "https://ml-site.cdn-apple.com/models/depth-pro-2/depthpro2-b-xb7m9egktw.pt".to_owned(),
                    sha256: "172a7bf6c3e2078a31b56f47148f861e25961f5bb0247b999fd7bad9f1036aae".to_owned(),
                },
                MissingCheckpoint {
                    tier: "FoV".to_owned(),
                    filename: "depthpro2-fov-ew55zg4kq7.pt".to_owned(),
                    expected_bytes: 93_884_773,
                    url: "https://ml-site.cdn-apple.com/models/depth-pro-2/depthpro2-fov-ew55zg4kq7.pt".to_owned(),
                    sha256: "37fd480f30883879bfed412716fc26e6f5fdd1dbc22fe7a3e37fa659a0a817c4".to_owned(),
                },
            ];
            let mut no_abort = || false;
            let mut noop = || {};
            let res = confirm_model_download_with_timeout(
                lang,
                &missing,
                Path::new(r"%LOCALAPPDATA%\BAE\YZDepthPro2\models"),
                auto_close_ms,
                &mut no_abort,
                &mut noop,
            );
            println!("confirm_result={res:?}");
        }
        "env-missing" => {
            let mut no_abort = || false;
            let mut noop = || {};
            let act = show_env_missing_dialog_with_timeout(
                lang,
                auto_close_ms,
                &mut no_abort,
                &mut noop,
            );
            println!("env_missing_action={act:?}");
        }
        _ => {
            show_help_dialog_with_timeout(lang, auto_close_ms);
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("preview_dialogs is Windows-only");
}
