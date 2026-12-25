use crate::errors::LoTaRResult;
use clap_complete::{Generator, generate};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::cli::args::completions::{CompletionShell, CompletionsAction, CompletionsArgs};
use crate::cli::handlers::{CommandHandler, emit_subcommand_overview};
use crate::output::OutputRenderer;
use crate::workspace::TasksDirectoryResolver;

pub struct CompletionsHandler;

impl CommandHandler for CompletionsHandler {
    type Args = CompletionsArgs;
    type Result = LoTaRResult<()>;

    fn execute(args: Self::Args, _project: Option<&str>, _resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        match args.action {
            None => {
                emit_subcommand_overview(renderer, &["completions"]);
                Ok(())
            }
            Some(CompletionsAction::Generate { shell, output, print }) => {
                let script = render_completion(shell).map_err(|err| format!("Failed to render completion script: {}", err))?;

                match output {
                    Some(path) => {
                        ensure_parent_exists(&path).map_err(|err| format!("Failed to prepare output directory {}: {}", path.display(), err))?;
                        let written = write_completion(shell, &script, &path).map_err(|err| format!("Failed to write completion: {}", err))?;
                        renderer.emit_success(format_args!("Generated {shell} completion at {}", written.display()));
                    }
                    None => print_completion(&script).map_err(|err| format!("Failed to write completion: {}", err))?,
                }

                if print {
                    renderer.emit_raw_stdout(&script);
                }

                Ok(())
            }
            Some(CompletionsAction::Install { shell }) => {
                let shells: Vec<CompletionShell> = match shell {
                    Some(shell) => vec![shell],
                    None => CompletionShell::supported_shells().to_vec(),
                };

                let mut installed_any = false;
                let mut warnings = Vec::new();

                for shell in shells {
                    let Some(target) = default_install_path(shell) else {
                        warnings.push(format!("Skipping {shell}: no default install location is configured for this shell"));
                        continue;
                    };

                    if let Some(parent) = target.parent()
                        && let Err(err) = fs::create_dir_all(parent)
                    {
                        warnings.push(format!("Could not create directory {} for {shell}: {}", parent.display(), err));
                        continue;
                    }

                    let written = render_completion(shell).and_then(|script| Ok(write_completion(shell, &script, &target)?));
                    match written {
                        Ok(actual) => {
                            renderer.emit_success(format_args!("Installed {shell} completion at {}", actual.display()));
                            installed_any = true;
                        }
                        Err(err) => {
                            warnings.push(format!("Failed to install {shell} completion: {}", err));
                        }
                    }
                }

                for warning in warnings {
                    renderer.emit_warning(&warning);
                }

                if installed_any {
                    renderer.emit_info("Restart your shell or source the generated file to enable completions.");
                    Ok(())
                } else {
                    Err("No completions were installed. See warnings for details.".into())
                }
            }
        }
    }
}

fn ensure_parent_exists(path: &Path) -> io::Result<()> {
    if path.exists() && path.is_dir() {
        fs::create_dir_all(path)
    } else if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() { fs::create_dir_all(parent) } else { Ok(()) }
    } else {
        Ok(())
    }
}

/// Generates into memory: `clap_complete` panics when it can't write (DEV-1774).
fn render_completion(shell: CompletionShell) -> LoTaRResult<String> {
    let mut cmd = crate::cli::base_command();
    let binary_name = cmd.get_name().to_string();
    let mut buffer = Vec::new();
    generate(shell.as_clap_shell(), &mut cmd, &binary_name, &mut buffer);
    String::from_utf8(buffer).map_err(|err| format!("Completion script is not valid UTF-8: {}", err).into())
}

/// Writes the script to `path`, under the shell's usual file name when that is a directory.
fn write_completion(shell: CompletionShell, script: &str, path: &Path) -> io::Result<PathBuf> {
    let target = if path.is_dir() { path.join(shell.as_clap_shell().file_name(crate::cli::base_command().get_name())) } else { path.to_path_buf() };
    fs::write(&target, script)?;
    Ok(target)
}

/// A reader that closes the pipe early (`| head -1`) has what it wants: no error.
fn print_completion(script: &str) -> io::Result<()> {
    let mut stdout = io::stdout();
    match stdout.write_all(script.as_bytes()).and_then(|()| stdout.flush()) {
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

fn default_install_path(shell: CompletionShell) -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    match shell {
        CompletionShell::Bash => {
            let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
            Some(base.join("bash-completion/completions/lotar"))
        }
        CompletionShell::Zsh => {
            if let Some(zdotdir) = std::env::var_os("ZDOTDIR") {
                return Some(PathBuf::from(zdotdir).join("completions/_lotar"));
            }
            if let Some(zsh) = std::env::var_os("ZSH") {
                return Some(PathBuf::from(zsh).join("completions/_lotar"));
            }
            if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
                return Some(PathBuf::from(data_home).join("zsh/site-functions/_lotar"));
            }
            Some(home.join(".zsh/completions/_lotar"))
        }
        CompletionShell::Fish => Some(home.join(".config/fish/completions/lotar.fish")),
        CompletionShell::Powershell => {
            let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
            Some(base.join("powershell/Scripts/lotar.ps1"))
        }
        CompletionShell::Elvish => Some(home.join(".config/elvish/lib/lotar.elv")),
    }
}
