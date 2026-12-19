use crate::tools::filesystem::WorkspaceGuard;
use crate::tools::python_executor::PythonSandbox;
use crate::traits::CoreError;
use serde_json::{json, Value};
use std::io::ErrorKind;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const FORBIDDEN_CHARS: &[char] = &['&', '|', ';', '<', '>', '^', '`', '\n', '\r'];
pub const CMD_BUILTINS: &[&str] = &["dir", "type", "echo", "tree"];

pub fn truncate_output(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let half = max_chars / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text.chars().skip(count.saturating_sub(half)).collect();
    format!("{head}\n… [output truncated] …\n{tail}")
}

fn split_command_args(command: &str) -> Result<Vec<String>, CoreError> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if q == '"' && ch == '\\' {
                    if let Some(&next) = chars.peek() {
                        if next == '"' || next == '\\' {
                            cur.push(chars.next().unwrap());
                        } else {
                            cur.push(ch);
                        }
                    } else {
                        cur.push(ch);
                    }
                } else {
                    cur.push(ch);
                }
            }
            None => {
                if ch.is_whitespace() {
                    if in_token {
                        args.push(std::mem::take(&mut cur));
                        in_token = false;
                    }
                } else if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                    in_token = true;
                } else {
                    cur.push(ch);
                    in_token = true;
                }
            }
        }
    }

    if quote.is_some() {
        return Err(CoreError::Tool(
            "Could not parse the command: No closing quotation".to_string(),
        ));
    }
    if in_token {
        args.push(cur);
    }
    Ok(args)
}

pub fn parse(command: &str, allowlist: &[String]) -> Result<Vec<String>, CoreError> {
    if command.chars().any(|c| FORBIDDEN_CHARS.contains(&c)) || command.contains("$(") {
        return Err(CoreError::Tool(
            "Command chaining, pipes and redirection aren't allowed; run one command at a time."
                .to_string(),
        ));
    }

    let argv = split_command_args(command)?;
    if argv.is_empty() {
        return Err(CoreError::Tool("Empty command".to_string()));
    }

    let exe_lc = argv[0].to_ascii_lowercase();
    let exe = exe_lc.strip_suffix(".exe").unwrap_or(&exe_lc);
    let allowed = allowlist.iter().any(|a| {
        let a_lc = a.to_ascii_lowercase();
        a_lc.strip_suffix(".exe").unwrap_or(&a_lc) == exe
    });

    if !allowed {
        return Err(CoreError::Tool(format!(
            "'{}' is not on the allowed command list ({}).",
            argv[0],
            allowlist.join(", ")
        )));
    }

    Ok(argv)
}

pub async fn run_command(
    guard: &WorkspaceGuard,
    sandbox: &PythonSandbox,
    command: &str,
    allowlist: &[String],
    timeout_s: f64,
    max_output: usize,
    cwd: Option<&str>,
) -> Result<Value, CoreError> {
    let argv = parse(command, allowlist)?;
    let exe_lc = argv[0].to_ascii_lowercase();
    let exe = exe_lc.strip_suffix(".exe").unwrap_or(&exe_lc);

    let workdir = if let Some(c) = cwd {
        guard.resolve(c, false)?
    } else {
        guard.default_root().path.clone()
    };

    let (program, cmd_args, sandbox_env): (String, Vec<String>, Option<_>) =
        if exe == "python" || exe == "pip" {
            if !sandbox.ready() {
                return Err(CoreError::Tool(
                    "The Python sandbox isn't set up yet".to_string(),
                ));
            }
            let mut full_args = Vec::new();
            if exe == "pip" {
                full_args.push("-m".to_string());
                full_args.push("pip".to_string());
            }
            full_args.extend(argv[1..].iter().cloned());
            (
                sandbox.python_path().to_string_lossy().into_owned(),
                full_args,
                Some(sandbox.env()),
            )
        } else {
            #[cfg(windows)]
            {
                if CMD_BUILTINS.contains(&exe) {
                    let mut full_args = vec!["/d".to_string(), "/c".to_string()];
                    full_args.extend(argv.iter().cloned());
                    ("cmd".to_string(), full_args, None)
                } else {
                    (argv[0].clone(), argv[1..].to_vec(), None)
                }
            }
            #[cfg(not(windows))]
            {
                (argv[0].clone(), argv[1..].to_vec(), None)
            }
        };

    let mut cmd = Command::new(&program);
    cmd.args(&cmd_args)
        .current_dir(&workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(ref env_map) = sandbox_env {
        cmd.env_clear();
        cmd.envs(env_map);
    }

    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let started = Instant::now();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(CoreError::Tool(format!(
                "'{}' is not installed or not on PATH",
                program
            )));
        }
        Err(e) => return Err(CoreError::Io(e)),
    };

    let child_guard = orqis_platform::create_child_guard(false);
    if let Some(pid) = child.id() {
        let _ = child_guard.assign(pid);
    }

    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut s) = stdout {
            let _ = s.read_to_end(&mut buf).await;
        }
        buf
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut s) = stderr {
            let _ = s.read_to_end(&mut buf).await;
        }
        buf
    });

    let wait_dur = Duration::from_secs_f64(if timeout_s.is_finite() && timeout_s > 0.0 {
        timeout_s
    } else {
        0.001
    });

    let status = match tokio::time::timeout(wait_dur, child.wait()).await {
        Ok(res) => res?,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = out_task.await;
            let _ = err_task.await;
            child_guard.close();
            return Err(CoreError::Tool(format!(
                "Command timed out after {:.0}s",
                timeout_s
            )));
        }
    };

    child_guard.close();
    let mut combined = out_task.await.unwrap_or_default();
    combined.extend(err_task.await.unwrap_or_default());

    let decoded = String::from_utf8_lossy(&combined);
    let text = truncate_output(&decoded, max_output);
    let duration_s = (started.elapsed().as_secs_f64() * 100.0).round() / 100.0;

    Ok(json!({
        "command": command,
        "exit_code": status.code(),
        "output": text,
        "cwd": guard.display(&workdir),
        "duration_s": duration_s,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rejects_chaining_and_disallowed() {
        let allow = vec![
            "dir".to_string(),
            "git".to_string(),
            "echo".to_string(),
            "type".to_string(),
        ];
        for bad in [
            "dir & del x",
            "git status | more",
            "echo hi > f.txt",
            "type a; rm b",
            "echo `x`",
            "echo $(whoami)",
        ] {
            let err = parse(bad, &allow).unwrap_err().to_string();
            assert!(
                err.contains("chaining"),
                "unexpected error for {bad}: {err}"
            );
        }

        assert_eq!(
            parse("git status", &["git".to_string()]).unwrap(),
            vec!["git", "status"]
        );
        assert_eq!(
            parse("GIT.EXE status", &["git".to_string()]).unwrap(),
            vec!["GIT.EXE", "status"]
        );
        let err = parse("powershell -c whoami", &["git".to_string()])
            .unwrap_err()
            .to_string();
        assert!(err.contains("not on the allowed"));
    }

    #[test]
    fn truncate_output_is_utf8_safe() {
        let s = "αβγδεζηθικλμνξοπ";
        let out = truncate_output(s, 6);
        assert!(out.contains("αβγ"));
        assert!(out.contains("ξοπ"));
        assert!(out.contains("truncated"));
    }
}
