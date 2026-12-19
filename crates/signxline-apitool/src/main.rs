//! `signxline-apitool extract` writes the contract; `signxline-apitool check`
//! confirms that a committed contract is what `extract` writes (exit 1 with
//! one line per difference, exit 2 on an error).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use serde_json::Value;
use signxline_apitool::{OperationRef, Provenance, check, extract, parse_operations, to_yaml};

#[derive(Parser)]
#[command(
    name = "signxline-apitool",
    about = "Extracts and checks api/esignature.yaml"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Writes the contract from the spec file and the operations list.
    Extract {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        operations: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Lists every difference between the committed contract and what
    /// `extract` writes.
    Check {
        #[arg(long)]
        spec: PathBuf,
        #[arg(long)]
        operations: PathBuf,
        #[arg(long)]
        contract: PathBuf,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(differences) if differences.is_empty() => ExitCode::SUCCESS,
        Ok(differences) => {
            for line in differences {
                println!("{line}");
            }
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("signxline-apitool: {e}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> Result<Vec<String>, String> {
    let provenance = Provenance::pinned();
    match cli.command {
        Command::Extract {
            spec,
            operations,
            out,
        } => {
            let spec = read_spec(&spec)?;
            let ops = read_operations(&operations)?;
            let contract = extract(&spec, &ops, &provenance).map_err(|e| e.to_string())?;
            let yaml = to_yaml(&contract).map_err(|e| e.to_string())?;
            std::fs::write(&out, yaml)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            Ok(Vec::new())
        }
        Command::Check {
            spec,
            operations,
            contract,
        } => {
            let spec = read_spec(&spec)?;
            let ops = read_operations(&operations)?;
            let text = read(&contract)?;
            let committed: Value = serde_norway::from_str(&text)
                .map_err(|e| format!("cannot parse {}: {e}", contract.display()))?;
            let mut differences = check(&spec, &ops, &provenance, &committed);
            if differences.is_empty() {
                // Same content: the bytes must be what `extract` writes too.
                let expected = extract(&spec, &ops, &provenance)
                    .and_then(|c| to_yaml(&c))
                    .map_err(|e| e.to_string())?;
                if expected != text {
                    differences.push(format!(
                        "{}: not byte-identical to what extract writes",
                        contract.display()
                    ));
                }
            }
            Ok(differences)
        }
    }
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn read_spec(path: &Path) -> Result<Value, String> {
    serde_json::from_str(&read(path)?).map_err(|e| format!("cannot parse {}: {e}", path.display()))
}

fn read_operations(path: &Path) -> Result<Vec<OperationRef>, String> {
    parse_operations(&read(path)?).map_err(|e| format!("cannot parse {}: {e}", path.display()))
}
