//! `muster projects`: list, add and remove saved project folders (`<muster_home>/projects.json`).

use anyhow::Result;
use clap::Subcommand;
use serde_json::json;
use std::process::ExitCode;

#[derive(Subcommand)]
pub enum ProjectsCmd {
    /// List saved project folders
    List,
    /// Add a project folder (or update its display name)
    Add {
        /// Folder path (`~/...` or absolute path; relative paths are resolved against the current directory)
        path: String,
        /// Optional display name (defaults to the folder's basename)
        #[arg(long)]
        name: Option<String>,
    },
    /// Remove a saved project folder
    Remove {
        /// Folder path to remove
        path: String,
    },
}

fn resolve_cli_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "~"
        || trimmed.starts_with("~/")
        || trimmed.starts_with("~\\")
    {
        return raw.to_string();
    }
    let p = std::path::Path::new(trimmed);
    if p.is_absolute() {
        return raw.to_string();
    }
    match std::env::current_dir() {
        Ok(cwd) => cwd.join(p).to_string_lossy().into_owned(),
        Err(_) => raw.to_string(),
    }
}

pub fn run(action: Option<ProjectsCmd>, json: bool) -> Result<ExitCode> {
    let home = muster_core::paths::muster_home();
    match action.unwrap_or(ProjectsCmd::List) {
        ProjectsCmd::List => {
            let projects = muster_core::projects::list(&home).map_err(|e| anyhow::anyhow!(e))?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "projects": projects }))?
                );
            } else if projects.is_empty() {
                println!("No saved projects.");
            } else {
                for p in &projects {
                    println!("{:28} {}", p.name, p.path);
                }
            }
        }
        ProjectsCmd::Add { path, name } => {
            let resolved = resolve_cli_path(&path);
            let project = muster_core::projects::add(&home, &resolved, name.as_deref())
                .map_err(|e| anyhow::anyhow!(e))?;
            let projects = muster_core::projects::list(&home).map_err(|e| anyhow::anyhow!(e))?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "project": project,
                        "projects": projects,
                    }))?
                );
            } else {
                println!("{}  {}", project.name, project.path);
            }
        }
        ProjectsCmd::Remove { path } => {
            let resolved = resolve_cli_path(&path);
            let removed =
                muster_core::projects::remove(&home, &resolved).map_err(|e| anyhow::anyhow!(e))?;
            let projects = muster_core::projects::list(&home).map_err(|e| anyhow::anyhow!(e))?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "removed": removed,
                        "projects": projects,
                    }))?
                );
            } else if removed {
                println!("removed {path}");
            } else {
                println!("not found: {path}");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
