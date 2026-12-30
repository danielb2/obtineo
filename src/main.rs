mod actions;
mod catalog;
mod checker;
mod model;
mod theme;
mod tui;

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.len() == 1 && is_version_flag(&arguments[0]) {
        println!("obtineo {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if !arguments.is_empty() {
        eprintln!("Usage: obtineo [-v|--version]");
        std::process::exit(2);
    }

    if let Err(error) = tui::run() {
        eprintln!("obtineo: {error}");
        std::process::exit(1);
    }
}

fn is_version_flag(argument: &str) -> bool {
    matches!(argument, "-v" | "--version")
}

#[cfg(test)]
mod tests {
    use super::is_version_flag;

    #[test]
    fn recognizes_version_flags() {
        assert!(is_version_flag("-v"));
        assert!(is_version_flag("--version"));
        assert!(!is_version_flag("-V"));
        assert!(!is_version_flag("version"));
    }
}
