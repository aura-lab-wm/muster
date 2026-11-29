//! `aura`: the CLI under its earliest name, kept for one release so scripts that call `aura` keep
//! working. The same program as `muster` (`muster.rs`): it parses, prints and exits exactly as
//! `muster` does.

fn main() -> std::process::ExitCode {
    muster_cli::main()
}
