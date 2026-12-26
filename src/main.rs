mod actions;
mod catalog;
mod checker;
mod model;
mod tui;

fn main() {
    if let Err(error) = tui::run() {
        eprintln!("obtineo: {error}");
        std::process::exit(1);
    }
}
