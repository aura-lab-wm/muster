//! `muster`: the CLI. Everything it does is in the library (`src/lib.rs`), shared with the alias
//! binaries `partita` and `aura`.

fn main() -> std::process::ExitCode {
    muster_cli::main()
}
