mod config;

use config::AppPaths;

fn main() {
    println!("agy-tui v{} — Phase 0 skeleton", env!("CARGO_PKG_VERSION"));

    match AppPaths::resolve() {
        Some(paths) => {
            println!("CLI dir      : {}", paths.cli_dir.display());
            println!("Summaries DB : {}", paths.summaries_db.display());
            println!("No-Project   : {}", paths.no_project_dir.display());
        }
        None => {
            eprintln!("Lỗi: Không đọc được biến môi trường HOME.");
            std::process::exit(1);
        }
    }
}
