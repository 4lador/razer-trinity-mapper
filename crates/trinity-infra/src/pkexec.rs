//! pkexec adapter: runs one command as root after a polkit
//! confirmation in the session's native dialog.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use trinity_app::error::AppError;
use trinity_app::ports::{PrivilegedCommand, PrivilegedRunner};

/// Directories holding admin tools: pkexec needs an absolute program
/// path, and tools like `usermod` or `modprobe` live outside the
/// user's `PATH` on some distros.
const TOOL_DIRS: &[&str] = &["/usr/bin", "/usr/sbin", "/bin", "/sbin"];

/// Runs commands through `pkexec` (polkit).
#[derive(Debug, Clone, Copy, Default)]
pub struct PkexecRunner;

impl PkexecRunner {
    pub fn new() -> Self {
        Self
    }
}

/// Resolves a program name to an absolute path; absolute paths pass
/// through when they exist. `None` when the program is not found
/// anywhere.
pub fn resolve_program(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let path = PathBuf::from(program);
        return path.exists().then_some(path);
    }
    let mut dirs: Vec<PathBuf> = TOOL_DIRS.iter().map(PathBuf::from).collect();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter().find(|dir| dir.join(program).exists())
}

impl PrivilegedRunner for PkexecRunner {
    fn run(&self, command: &PrivilegedCommand) -> Result<(), AppError> {
        let label = command.summary();
        let program = resolve_program(&command.program)
            .ok_or_else(|| AppError::Port(format!("program not found: {label}")))?;
        let mut process = Command::new("pkexec");
        process.arg(&program).args(&command.args);
        if command.stdin.is_some() {
            process.stdin(Stdio::piped());
        }
        process.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = process
            .spawn()
            .map_err(|err| AppError::Port(format!("pkexec {label}: {err}")))?;
        if let Some(input) = &command.stdin {
            let mut pipe = child
                .stdin
                .take()
                .ok_or_else(|| AppError::Port(format!("pkexec {label}: no stdin pipe")))?;
            pipe.write_all(input.as_bytes())
                .and_then(|()| pipe.flush())
                .map_err(|err| AppError::Port(format!("pkexec {label} (stdin): {err}")))?;
        }
        let output = child
            .wait_with_output()
            .map_err(|err| AppError::Port(format!("pkexec {label}: {err}")))?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status.code().unwrap_or(-1))
        } else {
            stderr
        };
        Err(AppError::Port(format!("pkexec {label}: {detail}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_programs_pass_through_when_they_exist() {
        assert_eq!(resolve_program("/bin/sh"), Some(PathBuf::from("/bin/sh")));
    }

    #[test]
    fn unknown_programs_resolve_to_none() {
        assert_eq!(resolve_program("/definitely/not/a/program"), None);
        assert_eq!(resolve_program("trinity-not-a-tool"), None);
    }

    #[test]
    fn standard_shell_resolves_from_tool_dirs() {
        // `sh` exists in every environment this test runs in
        // (container included): the lookup must find it.
        assert!(resolve_program("sh").is_some());
    }
}
