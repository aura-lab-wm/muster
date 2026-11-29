//! `aura`: the CLI under its earlier name, kept so scripts that call `aura` keep working. The same
//! program as `partita` (`partita.rs`): it parses, prints and exits exactly as `partita` does.

fn main() -> std::process::ExitCode {
    aura_cli::main()
}
