use anyhow::Result;
use clap::CommandFactory;
use clap_complete::aot::{Shell, generate};

use crate::Cli;

pub fn execute_completion(shell: &str) -> Result<i32> {
    let shell: Shell = shell.parse().map_err(|_| {
        anyhow::anyhow!("Invalid shell: {shell}. Supported shells: bash, zsh, fish, powershell")
    })?;

    let mut cmd = Cli::command();
    // `generate` panics with its own message when it cannot write (#899).
    let mut script = Vec::new();
    generate(shell, &mut cmd, "cora", &mut script);
    print!("{}", String::from_utf8_lossy(&script));

    Ok(0)
}
