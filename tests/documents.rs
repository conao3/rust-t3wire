//! The documents agree with the binary and use plain punctuation.

mod common;

use common::Host;
use std::path::{Path, PathBuf};

const README: &str = include_str!("../README.md");

/// Every text file below `path`.
fn texts(path: &Path) -> Vec<(PathBuf, String)> {
    if path.is_dir() {
        return std::fs::read_dir(path)
            .unwrap()
            .flat_map(|entry| texts(&entry.unwrap().path()))
            .collect();
    }
    vec![(path.into(), std::fs::read_to_string(path).unwrap())]
}

#[test]
fn documents_and_sources_avoid_the_forbidden_symbols() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = 0;
    for name in ["README.md", "AGENTS.md", "Cargo.toml", "src", "tests"] {
        for (path, text) in texts(&root.join(name)) {
            files += 1;
            for symbol in ['\u{b7}', '\u{30fb}', '\u{2014}', '\u{b6}', '\u{a7}'] {
                assert!(!text.contains(symbol), "{} has {symbol:?}", path.display());
            }
        }
    }
    assert!(files > 20, "{files}");
}

#[test]
fn the_readme_names_every_subcommand_and_option() {
    let host = Host::new();
    let names = |help: &str| -> Vec<String> {
        help.lines()
            .skip_while(|line| *line != "Commands:")
            .skip(1)
            .take_while(|line| line.starts_with("  "))
            .filter_map(|line| line.split_whitespace().next().map(str::to_string))
            .collect()
    };
    let mut leaves = 0;
    for command in names(&host.run(&["help"]).stdout) {
        for subcommand in names(&host.run(&[&command, "help"]).stdout) {
            leaves += 1;
            assert!(
                README.contains(&format!("{command} {subcommand}")),
                "{command} {subcommand}"
            );
            let help = host.run(&[&command, &subcommand, "help"]).stdout;
            for word in help.split_whitespace() {
                let option = word.trim_end_matches(',');
                if option.starts_with("--") && option != "--help" && option != "--version" {
                    assert!(README.contains(option), "{command} {subcommand} {option}");
                }
            }
        }
    }
    assert_eq!(leaves, 11);
}
