use crate::errors::ApplicationError;
use crate::models::{
    BlameLine, CommandLogEntry, ConflictFileContent, DiffLine, FileHistoryEntry, GitUserConfig,
    MergeCandidate, MergeQueueSnapshot, RebasePreview, RepositoryBranchTracking, RepositoryCommit,
    RepositoryCommitStats, RepositoryCommitTemplate, RepositoryComparison, RepositoryFile,
    RepositoryImage, RepositoryOperationState, RepositoryOperationStep, RepositorySnapshot,
    RepositoryStash, RepositorySubmodule, RepositoryWorktree,
};
use std::sync::{Mutex, OnceLock};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs,
    hash::{Hash, Hasher},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

const LANE_COLORS: [&str; 12] = [
    "#36cfc9", "#9254de", "#fa8c16", "#52c41a", "#f759ab", "#597ef7", "#13c2c2", "#eb2f96",
    "#d4b106", "#389e0d", "#2f54eb", "#cf1322",
];

static COMMAND_LOGS: OnceLock<Mutex<Vec<CommandLogEntry>>> = OnceLock::new();
static COMMAND_LOG_ID: OnceLock<Mutex<u64>> = OnceLock::new();

fn command_logs() -> &'static Mutex<Vec<CommandLogEntry>> {
    COMMAND_LOGS.get_or_init(|| Mutex::new(Vec::new()))
}

fn next_command_log_id() -> u64 {
    let mut id = COMMAND_LOG_ID
        .get_or_init(|| Mutex::new(0))
        .lock()
        .expect("command log id lock");
    *id += 1;
    *id
}

fn redact_log_urls(value: &str) -> String {
    let mut result = String::new();
    let mut remaining = value;
    while let Some(scheme_end) = remaining.find("://") {
        let authority_start = scheme_end + 3;
        let url_end = remaining[authority_start..]
            .find(|character: char| {
                character.is_whitespace() || matches!(character, '\'' | '"' | '<' | '>')
            })
            .map(|index| authority_start + index)
            .unwrap_or(remaining.len());
        let authority_end = remaining[authority_start..url_end]
            .find(['/', '?', '#'])
            .map(|index| authority_start + index)
            .unwrap_or(url_end);
        result.push_str(&remaining[..authority_start]);
        let authority = &remaining[authority_start..authority_end];
        if let Some(at) = authority.rfind('@') {
            result.push_str("[redacted]@");
            result.push_str(&authority[at + 1..]);
        } else {
            result.push_str(authority);
        }
        let suffix = &remaining[authority_end..url_end];
        if let Some(query) = suffix.find('?') {
            result.push_str(&suffix[..query]);
            result.push_str("?[redacted]");
        } else {
            result.push_str(suffix);
        }
        remaining = &remaining[url_end..];
    }
    result.push_str(remaining);
    result
}

fn sanitize_command(args: &[String]) -> String {
    let mut redact_next = false;
    args.iter()
        .map(|part| {
            let value = if redact_next {
                "[redacted]".to_string()
            } else {
                let safe = redact_log_urls(part);
                let shortened: String = safe.chars().take(180).collect();
                if shortened.chars().count() < safe.chars().count() {
                    format!("{shortened}…")
                } else {
                    shortened
                }
            };
            redact_next = matches!(
                part.as_str(),
                "-m" | "--message" | "user.email" | "user.name"
            );
            value
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn limit_log_output(value: String) -> String {
    let value = redact_log_urls(&value);
    let shortened: String = value.chars().take(20_000).collect();
    if shortened.chars().count() < value.chars().count() {
        format!("{shortened}\n…")
    } else {
        shortened
    }
}

#[cfg(test)]
mod command_log_redaction_tests {
    use super::*;

    #[test]
    fn hides_url_credentials_and_queries_in_commands_and_output() {
        let source = "https://user:secret@example.com/team/repo.git?token=private";
        let command = sanitize_command(&["clone".into(), source.into()]);
        let output = limit_log_output(format!(
            "Cloning {source}\nssh://git@example.com/team/repo.git"
        ));
        for value in [command, output] {
            assert!(!value.contains("secret"));
            assert!(!value.contains("private"));
            assert!(value.contains("example.com/team/repo.git"));
        }
        assert_eq!(
            limit_log_output("plain output\nhttps://example.com/repo.git".into()),
            "plain output\nhttps://example.com/repo.git"
        );
    }

    #[test]
    fn poster_commands_keep_output_out_of_the_command_log() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"));
        let output = git_poster_output(path, &["version"], None, 1024).expect("Git version");
        assert!(!output.is_empty());
        let command = format!("git -C {} version", path.display());
        let entry = load_command_logs()
            .into_iter()
            .rev()
            .find(|entry| entry.command == command)
            .expect("poster command log entry");
        assert!(entry.success);
        assert!(entry.stdout.is_empty());
    }

    #[test]
    fn poster_commands_reject_output_over_the_byte_limit() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"));
        let output = git_poster_output(path, &["--version"], None, 1024).expect("Git version");
        let exact =
            git_poster_output(path, &["--version"], None, output.len()).expect("exact limit");
        assert_eq!(exact, output);
        let error = git_poster_output(path, &["--version"], None, output.len() - 1)
            .expect_err("output exceeds limit");
        assert_eq!(error.code, "poster.tooLarge");
    }
}

fn record_command(
    path: &Path,
    args: &[String],
    output: &std::process::Output,
    started: SystemTime,
    include_output: bool,
) {
    let log_output = |bytes: &[u8]| {
        if include_output {
            limit_log_output(String::from_utf8_lossy(bytes).trim().to_string())
        } else {
            String::new()
        }
    };
    let entry = CommandLogEntry {
        id: next_command_log_id(),
        started_at: started
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
        duration_ms: started.elapsed().unwrap_or(Duration::ZERO).as_millis(),
        command: if path.as_os_str().is_empty() {
            format!("git {}", sanitize_command(args))
        } else {
            format!("git -C {} {}", path.display(), sanitize_command(args))
        },
        working_directory: path.to_string_lossy().to_string(),
        success: output.status.success(),
        exit_code: output.status.code(),
        stdout: log_output(&output.stdout),
        stderr: log_output(&output.stderr),
    };
    if let Ok(mut logs) = command_logs().lock() {
        logs.push(entry);
        if logs.len() > 500 {
            let excess = logs.len() - 500;
            logs.drain(0..excess);
        }
    }
}

pub fn load_command_logs() -> Vec<CommandLogEntry> {
    command_logs()
        .lock()
        .map(|logs| logs.clone())
        .unwrap_or_default()
}

pub fn clear_command_logs() {
    if let Ok(mut logs) = command_logs().lock() {
        logs.clear();
    }
}

fn command_output<I, S>(path: &Path, args: I) -> Result<String, ApplicationError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Ok(String::from_utf8_lossy(&command_output_bytes(path, args)?).into_owned())
}

fn command_output_bytes<I, S>(path: &Path, args: I) -> Result<Vec<u8>, ApplicationError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<String> = args
        .into_iter()
        .map(|value| value.as_ref().to_string_lossy().to_string())
        .collect();
    command_output_with_input(path, &args, None)
}

fn command_output_with_input(
    path: &Path,
    args: &[String],
    input: Option<&[u8]>,
) -> Result<Vec<u8>, ApplicationError> {
    run_git_command(path, args, input, None)
}

pub(crate) fn git_poster_output(
    path: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    stdout_limit: usize,
) -> Result<Vec<u8>, ApplicationError> {
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    run_git_command(path, &args, input, Some(stdout_limit))
}

fn run_git_command(
    path: &Path,
    args: &[String],
    input: Option<&[u8]>,
    poster_stdout_limit: Option<usize>,
) -> Result<Vec<u8>, ApplicationError> {
    let started = SystemTime::now();
    let mut command = Command::new("git");
    command.arg("-C").arg(path).args(args);
    if poster_stdout_limit.is_some() {
        command
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "");
    }
    #[cfg(target_os = "windows")]
    command.creation_flags(0x08000000);
    let (output, written, too_large) = if input.is_some() || poster_stdout_limit.is_some() {
        let mut child = command
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| ApplicationError::new("git.start").cause(error))?;
        // Drain both output streams while writing, even if Git reports an early error.
        std::thread::scope(|scope| {
            let writer = input.map(|input| {
                let mut stdin = child.stdin.take().expect("piped git stdin");
                scope.spawn(move || stdin.write_all(input))
            });
            let (output, too_large) = match poster_stdout_limit {
                Some(limit) => wait_for_poster_output(child, limit),
                None => (child.wait_with_output(), false),
            };
            let written = writer.map_or(Ok(()), |writer| writer.join().expect("git input writer"));
            (output, written, too_large)
        })
    } else {
        (
            Ok(command
                .output()
                .map_err(|error| ApplicationError::new("git.start").cause(error))?),
            Ok(()),
            false,
        )
    };
    let output = output.map_err(|error| ApplicationError::new("git.wait").cause(error))?;
    record_command(path, args, &output, started, poster_stdout_limit.is_none());
    if too_large {
        return Err(ApplicationError::new("poster.tooLarge"));
    }
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if message.is_empty() {
            ApplicationError::new("git.commandFailed")
        } else {
            ApplicationError::native(message)
        });
    }
    written.map_err(|error| ApplicationError::new("git.commandFailed").cause(error))?;
    Ok(output.stdout)
}

fn wait_for_poster_output(mut child: Child, limit: usize) -> (io::Result<Output>, bool) {
    let mut stdout = Vec::new();
    let mut stderr = child.stderr.take().expect("piped git stderr");
    std::thread::scope(|scope| {
        let error_reader = scope.spawn(move || -> io::Result<Vec<u8>> {
            let mut errors = Vec::new();
            stderr.by_ref().take(64 * 1024).read_to_end(&mut errors)?;
            io::copy(&mut stderr, &mut io::sink())?;
            Ok(errors)
        });
        let read = child
            .stdout
            .take()
            .expect("piped git stdout")
            .take(limit as u64 + 1)
            .read_to_end(&mut stdout);
        let too_large = stdout.len() > limit;
        if too_large || read.is_err() {
            let _ = child.kill();
        }
        let status = child.wait();
        let stderr = error_reader.join().expect("git stderr reader");
        let output = read.and_then(|_| {
            Ok(Output {
                status: status?,
                stdout,
                stderr: stderr?,
            })
        });
        (output, too_large)
    })
}

pub fn git_output(path: &Path, args: &[&str]) -> Result<String, ApplicationError> {
    command_output(path, args)
}

fn optional_git_output(path: &Path, args: &[&str]) -> String {
    git_output(path, args).unwrap_or_default()
}

fn global_git_output(args: &[&str]) -> Result<String, ApplicationError> {
    let args: Vec<String> = args.iter().map(|value| (*value).to_string()).collect();
    let started = SystemTime::now();
    let mut command = Command::new("git");
    command.args(&args);
    #[cfg(target_os = "windows")]
    command.creation_flags(0x08000000);
    let output = command
        .output()
        .map_err(|error| ApplicationError::new("git.start").cause(error))?;
    record_command(Path::new(""), &args, &output, started, true);
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if message.is_empty() {
            ApplicationError::new("git.commandFailed")
        } else {
            ApplicationError::native(message)
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn global_git_config_value(key: &str) -> String {
    global_git_output(&["config", "--global", "--get", key]).unwrap_or_default()
}

fn unset_global_git_config(key: &str) {
    let _ = global_git_output(&["config", "--global", "--unset-all", key]);
}

fn configured_global_commit_template_path() -> Option<PathBuf> {
    let value = global_git_output(&["config", "--global", "--path", "--get", "commit.template"])
        .ok()?
        .trim()
        .to_string();
    (!value.is_empty()).then(|| PathBuf::from(value))
}

fn default_global_commit_template_path() -> Result<PathBuf, ApplicationError> {
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    #[cfg(not(target_os = "windows"))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|value| PathBuf::from(value).join(".config")));
    base.map(|path| path.join("Branchline").join("commit-template.txt"))
        .ok_or_else(|| ApplicationError::new("configuration.homeUnavailable"))
}

fn resolved_git_path(root: &Path, name: &str) -> Result<PathBuf, ApplicationError> {
    let value = git_output(root, &["rev-parse", "--git-path", name])?;
    let path = PathBuf::from(value.trim());
    Ok(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })
}

pub fn load_git_user_config() -> GitUserConfig {
    let autocrlf = match global_git_config_value("core.autocrlf").as_str() {
        "true" => "true",
        "input" => "input",
        _ => "false",
    };
    let pull_strategy = if global_git_config_value("pull.ff") == "only" {
        "ff-only"
    } else if matches!(
        global_git_config_value("pull.rebase").as_str(),
        "true" | "merges" | "interactive"
    ) {
        "rebase"
    } else {
        "merge"
    };
    GitUserConfig {
        user_name: global_git_config_value("user.name"),
        user_email: global_git_config_value("user.email"),
        default_branch: {
            let configured = global_git_config_value("init.defaultBranch");
            if configured.is_empty() {
                "main".into()
            } else {
                configured
            }
        },
        autocrlf: autocrlf.into(),
        pull_strategy: pull_strategy.into(),
        commit_template_path: configured_global_commit_template_path()
            .map(|path| path.to_string_lossy().to_string()),
        commit_template_content: configured_global_commit_template_path()
            .and_then(|path| fs::read_to_string(path).ok())
            .unwrap_or_default(),
    }
}

pub fn update_git_user_config(
    user_name: &str,
    user_email: &str,
    default_branch: &str,
    autocrlf: &str,
    pull_strategy: &str,
    commit_template_content: &str,
) -> Result<GitUserConfig, ApplicationError> {
    let user_name = user_name.trim();
    let user_email = user_email.trim();
    let default_branch = default_branch.trim();
    if user_name.is_empty() {
        return Err(ApplicationError::new("configuration.nameRequired"));
    }
    if user_email.is_empty() || !user_email.contains('@') {
        return Err(ApplicationError::new("configuration.emailInvalid"));
    }
    if !matches!(autocrlf, "true" | "input" | "false") {
        return Err(ApplicationError::new("configuration.lineEndingInvalid"));
    }
    if !matches!(pull_strategy, "merge" | "rebase" | "ff-only") {
        return Err(ApplicationError::new("configuration.pullStrategyInvalid"));
    }
    global_git_output(&["check-ref-format", "--branch", default_branch])?;
    global_git_output(&["config", "--global", "user.name", user_name])?;
    global_git_output(&["config", "--global", "user.email", user_email])?;
    global_git_output(&["config", "--global", "init.defaultBranch", default_branch])?;
    global_git_output(&["config", "--global", "core.autocrlf", autocrlf])?;
    match pull_strategy {
        "rebase" => {
            global_git_output(&["config", "--global", "pull.rebase", "true"])?;
            unset_global_git_config("pull.ff");
        }
        "ff-only" => {
            global_git_output(&["config", "--global", "pull.rebase", "false"])?;
            global_git_output(&["config", "--global", "pull.ff", "only"])?;
        }
        _ => {
            global_git_output(&["config", "--global", "pull.rebase", "false"])?;
            unset_global_git_config("pull.ff");
        }
    }
    let template_content = commit_template_content.replace("\r\n", "\n");
    if template_content.trim().is_empty() {
        unset_global_git_config("commit.template");
    } else {
        let template_path = configured_global_commit_template_path()
            .unwrap_or(default_global_commit_template_path()?);
        if let Some(parent) = template_path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                ApplicationError::new("configuration.globalTemplateDirectory").cause(error)
            })?;
        }
        fs::write(&template_path, template_content.as_bytes()).map_err(|error| {
            ApplicationError::new("configuration.globalTemplateWrite").cause(error)
        })?;
        let template_path = template_path.to_string_lossy().to_string();
        global_git_output(&["config", "--global", "commit.template", &template_path])?;
    }
    Ok(load_git_user_config())
}

pub fn update_repository_commit_template(
    repository_path: &str,
    content: &str,
) -> Result<RepositorySnapshot, ApplicationError> {
    let root = repository_root(repository_path)?;
    let template_path = resolved_git_path(&root, "branchline-commit-template.txt")?;
    let template_content = content.replace("\r\n", "\n");
    if template_content.trim().is_empty() {
        let _ = git_output(
            &root,
            &["config", "--local", "--unset-all", "commit.template"],
        );
        let _ = fs::remove_file(&template_path);
    } else {
        if let Some(parent) = template_path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                ApplicationError::new("configuration.repositoryTemplateDirectory").cause(error)
            })?;
        }
        fs::write(&template_path, template_content.as_bytes()).map_err(|error| {
            ApplicationError::new("configuration.repositoryTemplateWrite").cause(error)
        })?;
        let template_path = template_path.to_string_lossy().to_string();
        git_output(
            &root,
            &["config", "--local", "commit.template", &template_path],
        )?;
    }
    read_repository(repository_path)
}

pub fn clear_repository_commit_template(
    repository_path: &str,
) -> Result<RepositorySnapshot, ApplicationError> {
    update_repository_commit_template(repository_path, "")
}

pub fn git_output_owned(path: &Path, args: &[String]) -> Result<String, ApplicationError> {
    command_output(path, args)
}

fn git_apply_cached(path: &Path, patch: &str, reverse: bool) -> Result<(), ApplicationError> {
    git_apply_cached_with_whitespace_option(path, patch, reverse, false)
}

fn git_apply_cached_ignoring_whitespace(path: &Path, patch: &str) -> Result<(), ApplicationError> {
    git_apply_cached_with_whitespace_option(path, patch, false, true)
}

fn git_apply_cached_with_whitespace_option(
    path: &Path,
    patch: &str,
    reverse: bool,
    ignore_context_whitespace: bool,
) -> Result<(), ApplicationError> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(path)
        .args(["apply", "--cached", "--recount", "--whitespace=nowarn"]);
    if reverse {
        command.arg("--reverse");
    }
    if ignore_context_whitespace {
        command.arg("--unidiff-zero");
        command.arg("--ignore-whitespace");
    }
    command.arg("-");
    #[cfg(target_os = "windows")]
    command.creation_flags(0x08000000);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| ApplicationError::new("git.start").cause(error))?;
    child
        .stdin
        .take()
        .ok_or_else(|| ApplicationError::new("patch.write"))?
        .write_all(patch.as_bytes())
        .map_err(|error| ApplicationError::new("patch.write").cause(error))?;
    let output = child
        .wait_with_output()
        .map_err(|error| ApplicationError::new("git.wait").cause(error))?;
    if output.status.success() {
        Ok(())
    } else {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if message.is_empty() {
            ApplicationError::new("patch.apply")
        } else {
            ApplicationError::native(message)
        })
    }
}

fn git_apply_reverse(path: &Path, patch: &str) -> Result<(), ApplicationError> {
    let mut command = Command::new("git");
    command.arg("-C").arg(path).args([
        "apply",
        "--reverse",
        "--recount",
        "--whitespace=nowarn",
        "-",
    ]);
    #[cfg(target_os = "windows")]
    command.creation_flags(0x08000000);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| ApplicationError::new("git.start").cause(error))?;
    child
        .stdin
        .take()
        .ok_or_else(|| ApplicationError::new("patch.write"))?
        .write_all(patch.as_bytes())
        .map_err(|error| ApplicationError::new("patch.write").cause(error))?;
    let output = child
        .wait_with_output()
        .map_err(|error| ApplicationError::new("git.wait").cause(error))?;
    if output.status.success() {
        Ok(())
    } else {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if message.is_empty() {
            ApplicationError::new("patch.restore")
        } else {
            ApplicationError::native(message)
        })
    }
}

fn git_success(path: &Path, args: &[&str]) -> bool {
    let mut command = Command::new("git");
    command.arg("-C").arg(path).args(args);
    #[cfg(target_os = "windows")]
    command.creation_flags(0x08000000);
    command.status().is_ok_and(|status| status.success())
}

fn initials(author: &str) -> String {
    let parts: Vec<&str> = author
        .split_whitespace()
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() >= 2 {
        return format!(
            "{}{}",
            parts[0].chars().next().unwrap_or('G'),
            parts[1].chars().next().unwrap_or('T')
        )
        .to_uppercase();
    }
    author.chars().take(2).collect::<String>().to_uppercase()
}

fn decorations(value: &str) -> Vec<String> {
    let mut result = Vec::new();
    for item in value.split(',') {
        let mut label = item.trim();
        if let Some((_, branch)) = label.split_once(" -> ") {
            label = branch.trim();
        }
        label = label.strip_prefix("tag: ").unwrap_or(label);
        label = label
            .strip_prefix("refs/heads/")
            .or_else(|| label.strip_prefix("refs/remotes/"))
            .or_else(|| label.strip_prefix("heads/"))
            .unwrap_or(label);
        if label.is_empty() || label == "HEAD" || label.contains("/HEAD") {
            continue;
        }
        if !result.iter().any(|item| item == label) {
            result.push(label.to_string());
        }
    }
    result
}

fn normalize_branch_name(value: &str) -> String {
    value
        .trim()
        .strip_prefix("refs/heads/")
        .or_else(|| value.trim().strip_prefix("heads/"))
        .unwrap_or(value.trim())
        .to_string()
}

fn assign_lanes(commits: &mut [RepositoryCommit]) {
    let known: HashSet<String> = commits
        .iter()
        .map(|commit| commit.full_hash.clone())
        .collect();
    let mut active: HashMap<String, usize> = HashMap::new();
    for commit in commits.iter_mut() {
        let occupied: HashSet<usize> = active.values().copied().collect();
        let lane = active.remove(&commit.full_hash).unwrap_or_else(|| {
            (0..)
                .find(|candidate| !occupied.contains(candidate))
                .unwrap_or(0)
        });
        commit.lane = lane;
        commit.color = LANE_COLORS[lane % LANE_COLORS.len()].into();

        let mut reserved: HashSet<usize> = active.values().copied().collect();
        for (index, parent) in commit
            .parents
            .iter()
            .filter(|parent| known.contains(*parent))
            .enumerate()
        {
            if active.contains_key(parent) {
                continue;
            }
            let parent_lane = if index == 0 && !reserved.contains(&lane) {
                lane
            } else {
                (0..)
                    .find(|candidate| !reserved.contains(candidate))
                    .unwrap_or(0)
            };
            active.insert(parent.clone(), parent_lane);
            reserved.insert(parent_lane);
        }
    }
}

const COMMIT_GRAPH_LIMIT: usize = 2_000;
const MAX_COMMIT_GRAPH_LIMIT: usize = 20_000;

const COMMIT_LOG_FORMAT: &str =
    "--pretty=format:%x1e%H%x1f%P%x1f%an%x1f%ae%x1f%cn%x1f%ce%x1f%aI%x1f%cI%x1f%D%x1f%B";

fn parse_commit_records(output: &str, stashes: &[RepositoryStash]) -> Vec<RepositoryCommit> {
    output
        .split('\x1e')
        .filter_map(|record| {
            let record = record.trim_matches(&['\r', '\n'][..]);
            if record.is_empty() {
                return None;
            }
            let fields: Vec<&str> = record.split('\x1f').collect();
            if fields.len() < 10 {
                return None;
            }
            let full_hash = fields[0].to_string();
            let parents: Vec<String> = fields[1]
                .split_whitespace()
                .map(ToString::to_string)
                .collect();
            let message = fields[9].trim().to_string();
            let title = message.lines().next().unwrap_or_default().to_string();
            let mut branches = decorations(fields[8]);
            let stash = stashes.iter().find(|stash| stash.hash == full_hash);
            if let Some(stash) = stash {
                branches.push(stash.reference.clone());
            }
            Some(RepositoryCommit {
                id: full_hash.chars().take(7).collect(),
                full_hash,
                parent: parents.first().cloned(),
                parents: parents.clone(),
                lane: 0,
                color: LANE_COLORS[0].into(),
                title,
                message,
                author: fields[2].to_string(),
                email: fields[3].to_string(),
                committer: fields[4].to_string(),
                committer_email: fields[5].to_string(),
                avatar: initials(fields[2]),
                time: fields[7].to_string(),
                author_time: fields[6].to_string(),
                commit_time: fields[7].to_string(),
                branches,
                status: if stash.is_some() {
                    Some("stash".into())
                } else if parents.len() > 1 {
                    Some("merge".into())
                } else {
                    None
                },
                files: 0,
                additions: 0,
                deletions: 0,
            })
        })
        .collect()
}

fn parse_commits(path: &Path, limit: usize, stashes: &[RepositoryStash]) -> Vec<RepositoryCommit> {
    let max_count = format!(
        "--max-count={}",
        limit.clamp(COMMIT_GRAPH_LIMIT, MAX_COMMIT_GRAPH_LIMIT)
    );
    let output = optional_git_output(
        path,
        &[
            "-c",
            "core.quotepath=false",
            "log",
            "--all",
            // Keep parents below their children while otherwise preferring
            // commit-date order. Unlike --topo-order, this does not move an
            // older side-branch commit ahead of a newer independent merge.
            "--date-order",
            &max_count,
            "--date=iso-strict",
            COMMIT_LOG_FORMAT,
        ],
    );

    let mut commits = parse_commit_records(&output, stashes);
    // `--all` only reaches the current refs/stash tip. Older entries live in
    // its reflog, and even the tip can fall beyond the normal history limit.
    let known: HashSet<_> = commits
        .iter()
        .map(|commit| commit.full_hash.as_str())
        .collect();
    let missing: Vec<_> = stashes
        .iter()
        .filter(|stash| !known.contains(stash.hash.as_str()))
        .collect();
    for batch in missing.chunks(128) {
        let mut args = vec![
            "log",
            "--no-walk=sorted",
            "--date=iso-strict",
            COMMIT_LOG_FORMAT,
        ];
        args.extend(batch.iter().map(|stash| stash.hash.as_str()));
        for commit in parse_commit_records(&optional_git_output(path, &args), stashes) {
            let position = commits
                .iter()
                .position(|candidate| {
                    commit
                        .parents
                        .iter()
                        .any(|parent| parent == &candidate.full_hash)
                })
                .unwrap_or(commits.len());
            commits.insert(position, commit);
        }
    }
    let stash_helper_parents: HashSet<String> = commits
        .iter()
        .filter(|commit| commit.status.as_deref() == Some("stash"))
        .flat_map(|commit| commit.parents.iter().skip(1).cloned())
        .collect();
    commits.retain(|commit| {
        !stash_helper_parents.contains(&commit.full_hash) || !commit.branches.is_empty()
    });
    assign_lanes(&mut commits);
    commits
}

fn collect_numstat(path: &Path, args: &[&str], stats: &mut HashMap<String, (usize, usize)>) {
    for line in optional_git_output(path, args).lines() {
        let columns: Vec<&str> = line.splitn(3, '\t').collect();
        if columns.len() != 3 {
            continue;
        }
        let value = stats.entry(columns[2].to_string()).or_default();
        value.0 += columns[0].parse().unwrap_or(0);
        value.1 += columns[1].parse().unwrap_or(0);
    }
}

fn porcelain_file_type(code: &str) -> &'static str {
    if matches!(code, "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU") {
        "U"
    } else if code == "??" || code.contains('A') {
        "A"
    } else if code.contains('D') {
        "D"
    } else if code.contains('R') {
        "R"
    } else {
        "M"
    }
}

fn count_added_lines(mut reader: impl Read) -> std::io::Result<usize> {
    // Match Git's default binary detection without requiring UTF-8 text.
    const BINARY_CHECK_BYTES: usize = 8000;
    let mut buffer = [0u8; 8192];
    let mut checked_bytes = 0;
    let mut lines = 0;
    let mut last_byte = None;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let check = read.min(BINARY_CHECK_BYTES - checked_bytes);
        if buffer[..check].contains(&0) {
            return Ok(0);
        }
        checked_bytes += check;
        lines += buffer[..read].iter().filter(|byte| **byte == b'\n').count();
        last_byte = Some(buffer[read - 1]);
    }
    Ok(lines + usize::from(last_byte.is_some_and(|byte| byte != b'\n')))
}

fn untracked_added_lines(path: &Path) -> std::io::Result<usize> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        // Git stores the link target itself, rather than the referenced file.
        let target = fs::read_link(path)?;
        return count_added_lines(target.as_os_str().as_encoded_bytes());
    }
    if metadata.is_file() {
        return count_added_lines(fs::File::open(path)?);
    }
    Ok(0)
}

fn parse_changed_files(path: &Path) -> Vec<RepositoryFile> {
    let mut unstaged_stats: HashMap<String, (usize, usize)> = HashMap::new();
    collect_numstat(
        path,
        &["-c", "core.quotepath=false", "diff", "--numstat", "--"],
        &mut unstaged_stats,
    );
    let mut staged_stats: HashMap<String, (usize, usize)> = HashMap::new();
    collect_numstat(
        path,
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "--cached",
            "--numstat",
            "--",
        ],
        &mut staged_stats,
    );

    let status = optional_git_output(
        path,
        &[
            "-c",
            "core.quotepath=false",
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
        ],
    );
    status
        .lines()
        .filter_map(|line| {
            if line.len() < 3 {
                return None;
            }
            let code = &line[..2];
            let raw_path = line[3..].trim();
            let file_path = raw_path
                .rsplit_once(" -> ")
                .map(|(_, next)| next)
                .unwrap_or(raw_path)
                .trim_matches('"')
                .to_string();
            let file_type = porcelain_file_type(code);
            let bytes = code.as_bytes();
            let staged = code != "??" && bytes.first().is_some_and(|value| *value != b' ');
            let unstaged = code == "??" || bytes.get(1).is_some_and(|value| *value != b' ');
            let (staged_add, staged_del) =
                staged_stats.get(&file_path).copied().unwrap_or_default();
            let (unstaged_add, unstaged_del) = if code == "??" {
                (
                    untracked_added_lines(&path.join(&file_path)).unwrap_or(0),
                    0,
                )
            } else {
                unstaged_stats.get(&file_path).copied().unwrap_or_default()
            };
            Some(RepositoryFile {
                path: file_path,
                r#type: file_type.into(),
                add: staged_add + unstaged_add,
                del: staged_del + unstaged_del,
                staged_add,
                staged_del,
                unstaged_add,
                unstaged_del,
                staged,
                unstaged,
                incoming: false,
            })
        })
        .collect()
}

fn incoming_changed_paths(path: &Path) -> HashSet<String> {
    optional_git_output(
        path,
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "--name-only",
            "--no-renames",
            "HEAD...@{upstream}",
            "--",
        ],
    )
    .lines()
    .map(str::trim)
    .filter(|line| !line.is_empty())
    .map(|line| line.trim_matches('"').to_string())
    .collect()
}

fn index_entries(
    path: &Path,
) -> (
    HashMap<String, (String, String)>,
    HashSet<String>,
    HashSet<String>,
) {
    let mut entries = HashMap::new();
    let mut gitlinks = HashSet::new();
    let mut conflicts = HashSet::new();
    for line in optional_git_output(
        path,
        &["-c", "core.quotepath=false", "ls-files", "--stage", "--"],
    )
    .lines()
    {
        let Some((metadata, file_path)) = line.split_once('\t') else {
            continue;
        };
        let fields: Vec<&str> = metadata.split_whitespace().collect();
        if fields.len() < 3 {
            continue;
        }
        let file_path = file_path.trim_matches('"').to_string();
        if fields[0] == "160000" {
            gitlinks.insert(file_path.clone());
        }
        if fields[2] == "0" {
            entries.insert(file_path, (fields[0].to_string(), fields[1].to_string()));
        } else {
            conflicts.insert(file_path);
        }
    }
    (entries, gitlinks, conflicts)
}

fn head_gitlink_paths(path: &Path) -> HashSet<String> {
    optional_git_output(
        path,
        &[
            "-c",
            "core.quotepath=false",
            "ls-tree",
            "-r",
            "--full-tree",
            "HEAD",
        ],
    )
    .lines()
    .filter_map(|line| {
        let (metadata, file_path) = line.split_once('\t')?;
        metadata
            .starts_with("160000 ")
            .then(|| file_path.trim_matches('"').to_string())
    })
    .collect()
}

fn gitlink_paths(path: &Path) -> HashSet<String> {
    let (_, mut gitlinks, _) = index_entries(path);
    gitlinks.extend(head_gitlink_paths(path));
    gitlinks
}

fn stashable_changed_paths(path: &Path) -> Vec<String> {
    let gitlinks = gitlink_paths(path);
    parse_changed_files(path)
        .into_iter()
        .filter(|file| !gitlinks.contains(&file.path))
        .map(|file| file.path)
        .collect()
}

fn with_gitlinks_excluded_from_stash<T>(
    path: &Path,
    action: impl FnOnce() -> Result<T, ApplicationError>,
) -> Result<T, ApplicationError> {
    let changed: HashSet<String> = parse_changed_files(path)
        .into_iter()
        .map(|file| file.path)
        .collect();
    let (index, index_gitlinks, conflicts) = index_entries(path);
    let mut gitlinks = head_gitlink_paths(path);
    gitlinks.extend(index_gitlinks);
    let changed_gitlinks: Vec<String> = gitlinks
        .into_iter()
        .filter(|file_path| changed.contains(file_path))
        .collect();
    if changed_gitlinks
        .iter()
        .any(|file_path| conflicts.contains(file_path))
    {
        return Err(ApplicationError::new("stash.gitlinkConflict"));
    }
    if changed_gitlinks.is_empty() {
        return action();
    }

    let states: Vec<(String, Option<(String, String)>)> = changed_gitlinks
        .iter()
        .map(|file_path| (file_path.clone(), index.get(file_path).cloned()))
        .collect();
    let mut reset_args = vec!["reset".to_string(), "-q".into(), "HEAD".into(), "--".into()];
    reset_args.extend(changed_gitlinks);
    git_output_owned(path, &reset_args)?;
    let result = action();

    let mut restore_error = None;
    for (file_path, state) in states {
        let restored = if let Some((mode, hash)) = state {
            git_output_owned(
                path,
                &[
                    "update-index".into(),
                    "--add".into(),
                    "--cacheinfo".into(),
                    mode,
                    hash,
                    file_path,
                ],
            )
        } else {
            git_output_owned(
                path,
                &[
                    "update-index".into(),
                    "--force-remove".into(),
                    "--".into(),
                    file_path,
                ],
            )
        };
        if let Err(error) = restored {
            restore_error = Some(error);
            break;
        }
    }
    match (result, restore_error) {
        (Ok(value), None) => Ok(value),
        (Err(error), None) => Err(error),
        (Ok(_), Some(error)) => Err(ApplicationError::new("stash.indexRestore").cause(error)),
        (Err(error), Some(restore_error)) => {
            Err(ApplicationError::new("stash.indexRestoreAfterFailure")
                .cause(error)
                .cause(restore_error))
        }
    }
}

fn hunk_start(header: &str, marker: char) -> Option<usize> {
    header
        .split_whitespace()
        .find(|part| part.starts_with(marker))
        .and_then(|part| part.trim_start_matches(marker).split(',').next())
        .and_then(|value| value.parse::<usize>().ok())
}

fn equal_ignoring_whitespace(left: &str, right: &str) -> bool {
    left.chars()
        .filter(|character| !character.is_whitespace())
        .eq(right.chars().filter(|character| !character.is_whitespace()))
}

fn has_non_whitespace_diff(path: &Path, args: &[String]) -> bool {
    let mut filtered_args = args.to_vec();
    let separator = filtered_args
        .iter()
        .position(|argument| argument == "--")
        .unwrap_or(filtered_args.len());
    filtered_args.splice(
        separator..separator,
        [
            "--ignore-all-space".to_string(),
            "--ignore-blank-lines".to_string(),
        ],
    );
    !optional_git_output(
        path,
        &filtered_args.iter().map(String::as_str).collect::<Vec<_>>(),
    )
    .is_empty()
}

fn parse_diff_text(diff: &str, show_whitespace: bool) -> Vec<DiffLine> {
    let mut rows: Vec<DiffLine> = Vec::new();
    let mut old_line = 0usize;
    let mut next_line = 0usize;
    let mut in_hunk = false;
    // Git separates patch records with LF. A preceding CR belongs to the file
    // content and must survive round trips through partial staging patches.
    for line in diff.split_terminator('\n') {
        if line.starts_with("@@") {
            old_line = hunk_start(line, '-').unwrap_or(1);
            next_line = hunk_start(line, '+').unwrap_or(1);
            in_hunk = true;
            continue;
        }
        if line.starts_with("\\ No newline") {
            if let Some(row) = rows.last_mut() {
                row.old_no_newline = row.kind != "add";
                row.new_no_newline = row.kind != "del";
            }
            continue;
        }
        if !in_hunk {
            continue;
        }
        let mut chars = line.chars();
        let prefix = chars.next().unwrap_or(' ');
        let code = chars.collect::<String>();
        let display_code = code.strip_suffix('\r').unwrap_or(&code).to_string();
        match prefix {
            '+' => {
                rows.push(DiffLine {
                    old: None,
                    next: Some(next_line),
                    kind: "add".into(),
                    code: display_code,
                    old_code: None,
                    new_code: Some(code),
                    old_no_newline: false,
                    new_no_newline: false,
                });
                next_line += 1;
            }
            '-' => {
                rows.push(DiffLine {
                    old: Some(old_line),
                    next: None,
                    kind: "del".into(),
                    code: display_code,
                    old_code: Some(code),
                    new_code: None,
                    old_no_newline: false,
                    new_no_newline: false,
                });
                old_line += 1;
            }
            ' ' => {
                rows.push(DiffLine {
                    old: Some(old_line),
                    next: Some(next_line),
                    kind: "same".into(),
                    code: display_code,
                    old_code: Some(code.clone()),
                    new_code: Some(code),
                    old_no_newline: false,
                    new_no_newline: false,
                });
                old_line += 1;
                next_line += 1;
            }
            _ => {}
        }
    }

    if show_whitespace {
        return rows;
    }

    let rows: Vec<DiffLine> = rows
        .into_iter()
        .filter(|row| row.kind == "same" || !row.code.trim().is_empty())
        .collect();

    let mut normalized = Vec::with_capacity(rows.len());
    let mut index = 0;
    while index < rows.len() {
        if rows[index].kind == "same" {
            normalized.push(rows[index].clone());
            index += 1;
            continue;
        }
        let start = index;
        while index < rows.len() && rows[index].kind != "same" {
            index += 1;
        }
        let deletions: Vec<(usize, DiffLine)> = rows[start..index]
            .iter()
            .enumerate()
            .filter(|(_, row)| row.kind == "del")
            .map(|(offset, row)| (start + offset, row.clone()))
            .collect();
        let additions: Vec<(usize, DiffLine)> = rows[start..index]
            .iter()
            .enumerate()
            .filter(|(_, row)| row.kind == "add")
            .map(|(offset, row)| (start + offset, row.clone()))
            .collect();
        let mut pending_deletions = Vec::new();
        let mut pending_additions = Vec::new();
        for pair_index in 0..deletions.len().max(additions.len()) {
            let deletion = deletions.get(pair_index).map(|(_, row)| row);
            let addition = additions.get(pair_index).map(|(_, row)| row);
            if let (Some(deletion), Some(addition)) = (deletion, addition) {
                if equal_ignoring_whitespace(&deletion.code, &addition.code) {
                    normalized.append(&mut pending_deletions);
                    normalized.append(&mut pending_additions);
                    normalized.push(DiffLine {
                        old: deletion.old,
                        next: addition.next,
                        kind: "same".into(),
                        code: addition.code.clone(),
                        old_code: deletion.old_code.clone(),
                        new_code: addition.new_code.clone(),
                        old_no_newline: deletion.old_no_newline,
                        new_no_newline: addition.new_no_newline,
                    });
                    continue;
                }
            }
            if let Some(row) = deletion {
                pending_deletions.push(row.clone());
            }
            if let Some(row) = addition {
                pending_additions.push(row.clone());
            }
        }
        normalized.append(&mut pending_deletions);
        normalized.append(&mut pending_additions);
    }
    normalized
}

pub fn parse_diff(
    path: &Path,
    file_path: &str,
    show_whitespace: bool,
) -> Result<Vec<DiffLine>, ApplicationError> {
    let mut args = vec![
        "-c",
        "core.quotepath=false",
        "diff",
        "--no-color",
        "--unified=100000",
        "HEAD",
    ]
    .into_iter()
    .map(str::to_string)
    .collect::<Vec<_>>();
    args.push("--".into());
    args.push(file_path.into());
    if !show_whitespace
        && git_success(path, &["ls-files", "--error-unmatch", "--", file_path])
        && !has_non_whitespace_diff(path, &args)
    {
        return Ok(Vec::new());
    }
    let diff = optional_git_output(path, &args.iter().map(String::as_str).collect::<Vec<_>>());
    let mut rows = parse_diff_text(&diff, show_whitespace);
    if rows.is_empty() && !git_success(path, &["ls-files", "--error-unmatch", "--", file_path]) {
        let root = path
            .canonicalize()
            .map_err(|error| ApplicationError::new("repository.access").cause(error))?;
        let candidate = path.join(file_path);
        if candidate.exists() {
            let resolved = candidate
                .canonicalize()
                .map_err(|error| ApplicationError::new("file.access").cause(error))?;
            if !resolved.starts_with(&root) {
                return Err(ApplicationError::new("file.outsideRepository"));
            }
            let content = std::fs::read_to_string(&resolved)
                .map_err(|_| ApplicationError::new("file.binaryPreview"))?;
            let line_count = content.lines().count();
            rows = content
                .lines()
                .enumerate()
                .map(|(index, code)| DiffLine {
                    old: None,
                    next: Some(index + 1),
                    kind: "add".into(),
                    code: code.to_string(),
                    old_code: None,
                    new_code: Some(code.to_string()),
                    old_no_newline: false,
                    new_no_newline: !content.ends_with('\n') && index + 1 == line_count,
                })
                .filter(|row| show_whitespace || !row.code.trim().is_empty())
                .collect();
        }
    }
    Ok(rows)
}

pub fn parse_unstaged_diff(
    path: &Path,
    file_path: &str,
    show_whitespace: bool,
) -> Result<Vec<DiffLine>, ApplicationError> {
    let file_path = validated_file_path(file_path)?;
    let mut args = vec![
        "-c",
        "core.quotepath=false",
        "diff",
        "--no-color",
        "--unified=100000",
    ]
    .into_iter()
    .map(str::to_string)
    .collect::<Vec<_>>();
    args.push("--".into());
    args.push(file_path.clone());
    let is_tracked = git_success(path, &["ls-files", "--error-unmatch", "--", &file_path]);
    if !show_whitespace && is_tracked && !has_non_whitespace_diff(path, &args) {
        return Ok(Vec::new());
    }
    let diff = optional_git_output(path, &args.iter().map(String::as_str).collect::<Vec<_>>());
    let mut rows = parse_diff_text(&diff, show_whitespace);
    if rows.is_empty() && !is_tracked {
        let root = path
            .canonicalize()
            .map_err(|error| ApplicationError::new("repository.access").cause(error))?;
        let candidate = root.join(&file_path);
        if candidate.exists() {
            let resolved = candidate
                .canonicalize()
                .map_err(|error| ApplicationError::new("file.access").cause(error))?;
            if !resolved.starts_with(&root) {
                return Err(ApplicationError::new("file.outsideRepository"));
            }
            let content = std::fs::read_to_string(&resolved)
                .map_err(|_| ApplicationError::new("file.binaryPreview"))?;
            let line_count = content.lines().count();
            rows = content
                .lines()
                .enumerate()
                .map(|(index, code)| DiffLine {
                    old: None,
                    next: Some(index + 1),
                    kind: "add".into(),
                    code: code.to_string(),
                    old_code: None,
                    new_code: Some(code.to_string()),
                    old_no_newline: false,
                    new_no_newline: !content.ends_with('\n') && index + 1 == line_count,
                })
                .filter(|row| show_whitespace || !row.code.trim().is_empty())
                .collect();
        }
    }
    Ok(rows)
}

pub fn load_unstaged_non_whitespace_patch(
    repository_path: &str,
    file_path: &str,
) -> Result<String, ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_path = validated_file_path(file_path)?;
    let patch = git_output(
        &root,
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "--no-color",
            "--ignore-all-space",
            "--ignore-blank-lines",
            "--unified=0",
            "--",
            &file_path,
        ],
    )?;
    if patch.is_empty() {
        return Ok(patch);
    }
    let mut has_content_change = false;
    let patch = patch
        .lines()
        .filter(|line| {
            if line.starts_with("+++") || line.starts_with("---") {
                return true;
            }
            let Some(code) = line.strip_prefix('+').or_else(|| line.strip_prefix('-')) else {
                return true;
            };
            if code.trim().is_empty() {
                return false;
            }
            has_content_change = true;
            true
        })
        .collect::<Vec<_>>()
        .join("\n");
    if !has_content_change {
        return Ok(String::new());
    }
    Ok(if patch.is_empty() {
        patch
    } else {
        format!("{patch}\n")
    })
}

pub fn parse_staged_diff(
    path: &Path,
    file_path: &str,
    show_whitespace: bool,
) -> Result<Vec<DiffLine>, ApplicationError> {
    let file_path = validated_file_path(file_path)?;
    let mut args = vec![
        "-c",
        "core.quotepath=false",
        "diff",
        "--cached",
        "--no-color",
        "--unified=100000",
    ]
    .into_iter()
    .map(str::to_string)
    .collect::<Vec<_>>();
    args.push("--".into());
    args.push(file_path);
    if !show_whitespace && !has_non_whitespace_diff(path, &args) {
        return Ok(Vec::new());
    }
    let diff = optional_git_output(path, &args.iter().map(String::as_str).collect::<Vec<_>>());
    Ok(parse_diff_text(&diff, show_whitespace))
}

fn resolve_commit(path: &Path, reference: &str) -> Result<String, ApplicationError> {
    let object = git_output_owned(
        path,
        &[
            "rev-parse".into(),
            "--verify".into(),
            "--end-of-options".into(),
            reference.into(),
        ],
    )?
    .trim()
    .to_string();
    if object.len() != 40 || !object.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(
            ApplicationError::new("reference.invalid").param("reference", reference.to_string())
        );
    }
    let commit = git_output_owned(
        path,
        &[
            "rev-parse".into(),
            "--verify".into(),
            format!("{object}^{{commit}}"),
        ],
    )?
    .trim()
    .to_string();
    if commit.len() != 40 || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(
            ApplicationError::new("reference.invalid").param("reference", reference.to_string())
        );
    }
    Ok(commit)
}

pub fn parse_compare_diff(
    repository_path: &str,
    base: &str,
    target: &str,
    file_path: &str,
    show_whitespace: bool,
) -> Result<Vec<DiffLine>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_path = validated_file_path(file_path)?;
    let base_hash = resolve_commit(&root, base)?;
    let target_hash = resolve_commit(&root, target)?;
    let range = format!("{base_hash}..{target_hash}");
    let mut args = vec![
        "-c".into(),
        "core.quotepath=false".into(),
        "diff".into(),
        "--no-color".into(),
        range,
        "--unified=100000".into(),
    ];
    args.push("--".into());
    args.push(file_path);
    let diff = git_output_owned(&root, &args)?;
    Ok(parse_diff_text(&diff, show_whitespace))
}

fn parse_worktrees(path: &Path) -> Vec<RepositoryWorktree> {
    optional_git_output(path, &["worktree", "list", "--porcelain"])
        .split("\n\n")
        .filter_map(|record| {
            let mut worktree = RepositoryWorktree {
                path: String::new(),
                branch: None,
                head: None,
                bare: false,
                locked: None,
                prunable: None,
            };
            for line in record.lines() {
                if let Some(value) = line.strip_prefix("worktree ") {
                    worktree.path = value.to_string();
                } else if let Some(value) = line.strip_prefix("HEAD ") {
                    worktree.head = Some(value.to_string());
                } else if let Some(value) = line.strip_prefix("branch ") {
                    worktree.branch = Some(
                        value
                            .strip_prefix("refs/heads/")
                            .unwrap_or(value)
                            .to_string(),
                    );
                } else if line == "bare" {
                    worktree.bare = true;
                } else if let Some(value) = line.strip_prefix("locked") {
                    worktree.locked = Some(value.trim().to_string());
                } else if let Some(value) = line.strip_prefix("prunable") {
                    worktree.prunable = Some(value.trim().to_string());
                }
            }
            (!worktree.path.is_empty()).then_some(worktree)
        })
        .collect()
}

pub(crate) fn parse_submodules(path: &Path) -> Vec<RepositorySubmodule> {
    optional_git_output(path, &["submodule", "status", "--recursive"])
        .lines()
        .filter_map(|line| {
            let marker = line.chars().next()?;
            let fields: Vec<&str> = line[marker.len_utf8()..].split_whitespace().collect();
            if fields.len() < 2 {
                return None;
            }
            let status = match marker {
                ' ' => "ok",
                '+' => "modified",
                '-' => "uninitialized",
                'U' => "missing",
                _ => "unknown",
            };
            let branch = fields
                .get(2)
                .map(|value| value.trim_matches(&['(', ')'][..]).to_string());
            Some(RepositorySubmodule {
                path: fields[1].to_string(),
                hash: fields[0].to_string(),
                status: status.into(),
                branch,
            })
        })
        .collect()
}

fn normalized_path_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn worktree_entry<'a>(
    root: &Path,
    requested_path: &str,
    worktrees: &'a [RepositoryWorktree],
) -> Result<&'a RepositoryWorktree, ApplicationError> {
    let requested = PathBuf::from(requested_path.trim());
    let requested = if requested.is_absolute() {
        requested
    } else {
        root.join(requested)
    };
    let key = normalized_path_key(&requested);
    worktrees
        .iter()
        .find(|worktree| normalized_path_key(Path::new(&worktree.path)) == key)
        .ok_or_else(|| {
            ApplicationError::new("worktree.missing").param("path", requested.display().to_string())
        })
}

fn validated_submodule_path(root: &Path, requested_path: &str) -> Result<String, ApplicationError> {
    let requested = requested_path
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string();
    if requested.is_empty() {
        return Err(ApplicationError::new("submodule.pathRequired"));
    }
    parse_submodules(root)
        .into_iter()
        .find(|submodule| submodule.path.replace('\\', "/") == requested)
        .map(|submodule| submodule.path)
        .ok_or_else(|| {
            ApplicationError::new("submodule.missing").param("requested", requested.to_string())
        })
}

pub fn create_repository_worktree(
    repository_path: &str,
    worktree_path: &str,
    branch: &str,
    create_branch: bool,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let requested = worktree_path.trim();
    if requested.is_empty() {
        return Err(ApplicationError::new("worktree.pathRequired"));
    }
    let destination = PathBuf::from(requested);
    let destination = if destination.is_absolute() {
        destination
    } else {
        root.join(destination)
    };
    if parse_worktrees(&root).iter().any(|worktree| {
        normalized_path_key(Path::new(&worktree.path)) == normalized_path_key(&destination)
    }) {
        return Err(ApplicationError::new("worktree.exists")
            .param("path", destination.display().to_string()));
    }

    let branch = branch.trim();
    if branch.is_empty() {
        return Err(ApplicationError::new("worktree.branchRequired"));
    }
    git_output_owned(
        &root,
        &["check-ref-format".into(), "--branch".into(), branch.into()],
    )?;
    let branch_exists = parse_local_branches(&root)
        .iter()
        .any(|item| item == branch);
    if create_branch && branch_exists {
        return Err(ApplicationError::new("branch.exists").param("branch", branch.to_string()));
    }
    if !create_branch && !branch_exists {
        return Err(
            ApplicationError::new("branch.localMissing").param("branch", branch.to_string())
        );
    }

    let mut args = vec!["worktree".into(), "add".into()];
    if create_branch {
        args.extend(["-b".into(), branch.into()]);
    }
    args.push(destination.to_string_lossy().to_string());
    args.push(if create_branch {
        "HEAD".into()
    } else {
        branch.into()
    });
    git_output_owned(&root, &args).map(|_| ())
}

pub fn remove_repository_worktree(
    repository_path: &str,
    worktree_path: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let worktrees = parse_worktrees(&root);
    let worktree = worktree_entry(&root, worktree_path, &worktrees)?;
    if normalized_path_key(Path::new(&worktree.path)) == normalized_path_key(&root) {
        return Err(ApplicationError::new("worktree.removeCurrent"));
    }
    git_output_owned(
        &root,
        &[
            "worktree".into(),
            "remove".into(),
            "--force".into(),
            worktree.path.clone(),
        ],
    )
    .map(|_| ())
}

pub fn set_repository_worktree_lock(
    repository_path: &str,
    worktree_path: &str,
    locked: bool,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let worktrees = parse_worktrees(&root);
    let worktree = worktree_entry(&root, worktree_path, &worktrees)?;
    let args = if locked {
        vec![
            "worktree".into(),
            "lock".into(),
            "--reason".into(),
            "Branchline".into(),
            worktree.path.clone(),
        ]
    } else {
        vec!["worktree".into(), "unlock".into(), worktree.path.clone()]
    };
    git_output_owned(&root, &args).map(|_| ())
}

pub fn prune_repository_worktrees(repository_path: &str) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    git_output(&root, &["worktree", "prune"]).map(|_| ())
}

pub fn initialize_repository_submodule(
    repository_path: &str,
    submodule_path: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let submodule = validated_submodule_path(&root, submodule_path)?;
    git_output_owned(
        &root,
        &["submodule".into(), "init".into(), "--".into(), submodule],
    )
    .map(|_| ())
}

pub fn update_repository_submodule(
    repository_path: &str,
    submodule_path: Option<&str>,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let mut args = vec![
        "submodule".into(),
        "update".into(),
        "--init".into(),
        "--recursive".into(),
    ];
    if let Some(submodule_path) = submodule_path {
        args.extend([
            "--".into(),
            validated_submodule_path(&root, submodule_path)?,
        ]);
    }
    git_output_owned(&root, &args).map(|_| ())
}

pub fn sync_repository_submodules(repository_path: &str) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    git_output(&root, &["submodule", "sync", "--recursive"]).map(|_| ())
}

pub fn deinitialize_repository_submodule(
    repository_path: &str,
    submodule_path: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let submodule = validated_submodule_path(&root, submodule_path)?;
    git_output_owned(
        &root,
        &["submodule".into(), "deinit".into(), "--".into(), submodule],
    )
    .map(|_| ())
}

fn parse_branches(path: &Path) -> Vec<String> {
    let mut branches: Vec<String> = optional_git_output(
        path,
        &[
            "for-each-ref",
            "--format=%(refname:strip=2)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .lines()
    .map(str::trim)
    .filter(|branch| !branch.is_empty() && !branch.ends_with("/HEAD"))
    .map(ToString::to_string)
    .collect();
    branches.sort();
    branches.dedup();
    branches
}

pub(crate) fn parse_remote_branches(path: &Path) -> Vec<String> {
    optional_git_output(
        path,
        &[
            "for-each-ref",
            "--format=%(refname:strip=2)",
            "refs/remotes",
        ],
    )
    .lines()
    .map(str::trim)
    .filter(|branch| !branch.is_empty() && !branch.ends_with("/HEAD"))
    .map(ToString::to_string)
    .collect()
}

pub(crate) fn parse_local_branches(path: &Path) -> Vec<String> {
    optional_git_output(
        path,
        &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads"],
    )
    .lines()
    .map(str::trim)
    .filter(|branch| !branch.is_empty())
    .map(ToString::to_string)
    .collect()
}

fn repository_default_branch(root: &Path) -> Option<String> {
    optional_git_output(
        root,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
    )
    .trim()
    .strip_prefix("origin/")
    .filter(|branch| !branch.is_empty())
    .map(str::to_owned)
}

fn parse_branch_tracking(path: &Path) -> HashMap<String, RepositoryBranchTracking> {
    let mut result = HashMap::new();
    let refs = optional_git_output(
        path,
        &[
            "for-each-ref",
            "--format=%(refname:strip=2)\t%(upstream:short)",
            "refs/heads",
        ],
    );
    for record in refs.lines() {
        let Some((branch, upstream)) = record.split_once('\t') else {
            continue;
        };
        let branch = branch.trim();
        let upstream = upstream.trim();
        if branch.is_empty() {
            continue;
        }
        let (ahead, behind) = if upstream.is_empty() {
            (0, 0)
        } else {
            let range = format!("{branch}...{upstream}");
            let counts = git_output_owned(
                path,
                &[
                    "rev-list".into(),
                    "--left-right".into(),
                    "--count".into(),
                    range,
                ],
            )
            .unwrap_or_default();
            let values: Vec<usize> = counts
                .split_whitespace()
                .take(2)
                .map(|value| value.parse().unwrap_or(0))
                .collect();
            (
                values.first().copied().unwrap_or(0),
                values.get(1).copied().unwrap_or(0),
            )
        };
        result.insert(
            branch.to_string(),
            RepositoryBranchTracking {
                upstream: (!upstream.is_empty()).then_some(upstream.to_string()),
                ahead,
                behind,
            },
        );
    }
    result
}

fn parse_tags(path: &Path) -> Vec<String> {
    optional_git_output(path, &["tag", "--list", "--sort=-creatordate"])
        .lines()
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn parse_stashes(path: &Path) -> Vec<RepositoryStash> {
    optional_git_output(
        path,
        &[
            "stash",
            "list",
            "--pretty=format:%x1e%gd%x1f%H%x1f%gs%x1f%an%x1f%aI",
        ],
    )
    .split('\x1e')
    .filter_map(|record| {
        let fields: Vec<&str> = record.trim().split('\x1f').collect();
        (fields.len() >= 5).then(|| RepositoryStash {
            reference: fields[0].to_string(),
            hash: fields[1].to_string(),
            message: fields[2].to_string(),
            author: fields[3].to_string(),
            time: fields[4].to_string(),
        })
    })
    .collect()
}

fn parse_commit_template(path: &Path) -> Option<RepositoryCommitTemplate> {
    let configured = optional_git_output(path, &["config", "--path", "--get", "commit.template"])
        .trim()
        .to_string();
    if configured.is_empty() {
        return None;
    }
    let configured_path = PathBuf::from(&configured);
    let resolved = if configured_path.is_absolute() {
        configured_path
    } else {
        path.join(configured_path)
    };
    Some(RepositoryCommitTemplate {
        path: resolved.to_string_lossy().to_string(),
        content: std::fs::read_to_string(&resolved).unwrap_or_default(),
    })
}

// `canonicalize` answers with the extended-length form on Windows (`\\?\E:\repo`), which is not what
// the user typed and not what the rest of the app compares against. `\\?\UNC\server\share` maps back
// to the ordinary `\\server\share` spelling.
pub(crate) fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

fn superproject_working_tree(path: &Path) -> Option<String> {
    let value = optional_git_output(path, &["rev-parse", "--show-superproject-working-tree"])
        .trim()
        .to_string();
    if value.is_empty() {
        return None;
    }
    let resolved = std::fs::canonicalize(&value).unwrap_or_else(|_| PathBuf::from(value));
    Some(display_path(&resolved))
}

pub fn repository_root(selected_path: &str) -> Result<PathBuf, ApplicationError> {
    let selected = Path::new(selected_path);
    if !selected.exists() || !selected.is_dir() {
        return Err(ApplicationError::new("repository.directoryMissing"));
    }
    let root_output = git_output(selected, &["rev-parse", "--show-toplevel"])
        .map_err(|_| ApplicationError::new("repository.notGit"))?;
    Ok(PathBuf::from(root_output.trim()))
}

fn git_internal_path(root: &Path, name: &str) -> PathBuf {
    let value = optional_git_output(root, &["rev-parse", "--git-path", name])
        .trim()
        .to_string();
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn operation_steps(root: &Path, range: &str, current_step: usize) -> Vec<RepositoryOperationStep> {
    let output = optional_git_output(
        root,
        &[
            "log",
            "--reverse",
            "--topo-order",
            "--no-merges",
            "--format=%H%x1f%h%x1f%s%x1f%an%x1e",
            range,
        ],
    );
    output
        .split('\x1e')
        .enumerate()
        .filter_map(|(index, record)| {
            let fields: Vec<&str> = record.trim().split('\x1f').collect();
            if fields.len() < 4 || fields[0].is_empty() {
                return None;
            }
            Some(RepositoryOperationStep {
                hash: fields[0].into(),
                short_hash: fields[1].into(),
                title: fields[2].into(),
                author: fields[3].into(),
                status: if index + 1 < current_step {
                    "applied".into()
                } else if index + 1 == current_step {
                    "current".into()
                } else {
                    "pending".into()
                },
            })
        })
        .collect()
}

fn unresolved_paths(root: &Path) -> Vec<String> {
    optional_git_output(
        root,
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "--name-only",
            "--diff-filter=U",
        ],
    )
    .lines()
    .map(str::trim)
    .filter(|path| !path.is_empty())
    .map(ToString::to_string)
    .collect()
}

fn repository_operation(root: &Path) -> Option<RepositoryOperationState> {
    let conflicts = unresolved_paths(root);
    let merge_head = git_internal_path(root, "MERGE_HEAD");
    let cherry_pick_head = git_internal_path(root, "CHERRY_PICK_HEAD");
    let rebase_merge = git_internal_path(root, "rebase-merge");
    let rebase_apply = git_internal_path(root, "rebase-apply");
    let (kind, current_step, total_steps, original_branch, onto, current_commit, message, steps) =
        if rebase_merge.is_dir() || rebase_apply.is_dir() {
            let directory = if rebase_merge.is_dir() {
                rebase_merge
            } else {
                rebase_apply
            };
            let current_step = read_trimmed(&directory.join("msgnum"))
                .or_else(|| read_trimmed(&directory.join("next")))
                .and_then(|value| value.parse().ok())
                .unwrap_or(1);
            let total_steps = read_trimmed(&directory.join("end"))
                .or_else(|| read_trimmed(&directory.join("last")))
                .and_then(|value| value.parse().ok())
                .unwrap_or(current_step);
            let onto = read_trimmed(&directory.join("onto"));
            let original_head = read_trimmed(&directory.join("orig-head"))
                .or_else(|| read_trimmed(&git_internal_path(root, "ORIG_HEAD")));
            let original_branch = read_trimmed(&directory.join("head-name"))
                .map(|value| value.trim_start_matches("refs/heads/").to_string());
            let range = match (&onto, &original_head) {
                (Some(onto), Some(head)) => format!("{onto}..{head}"),
                _ => "HEAD".into(),
            };
            let current_commit = read_trimmed(&git_internal_path(root, "REBASE_HEAD"));
            let message = current_commit.as_ref().and_then(|hash| {
                git_output_owned(
                    root,
                    &[
                        "show".into(),
                        "-s".into(),
                        "--format=%B".into(),
                        hash.clone(),
                    ],
                )
                .ok()
                .map(|value| value.trim().to_string())
            });
            (
                "rebase",
                current_step,
                total_steps,
                original_branch,
                onto,
                current_commit,
                message,
                operation_steps(root, &range, current_step),
            )
        } else if merge_head.is_file() {
            let current_commit = read_trimmed(&merge_head);
            let message = read_trimmed(&git_internal_path(root, "MERGE_MSG"));
            (
                "merge",
                1,
                1,
                None,
                None,
                current_commit,
                message,
                Vec::new(),
            )
        } else if cherry_pick_head.is_file() {
            let current_commit = read_trimmed(&cherry_pick_head);
            let message = current_commit.as_ref().and_then(|hash| {
                git_output_owned(
                    root,
                    &[
                        "show".into(),
                        "-s".into(),
                        "--format=%B".into(),
                        hash.clone(),
                    ],
                )
                .ok()
                .map(|value| value.trim().to_string())
            });
            (
                "cherry-pick",
                1,
                1,
                None,
                None,
                current_commit,
                message,
                Vec::new(),
            )
        } else if !conflicts.is_empty() {
            ("conflict", 0, 0, None, None, None, None, Vec::new())
        } else {
            return None;
        };
    Some(RepositoryOperationState {
        kind: kind.into(),
        original_branch,
        onto,
        current_step,
        total_steps,
        current_commit,
        message,
        conflicts,
        steps,
    })
}

pub fn repository_state_token(selected_path: &str) -> Result<String, ApplicationError> {
    let root = repository_root(selected_path)?;
    let status = command_output_bytes(
        &root,
        [
            "status",
            "--porcelain=v1",
            "--branch",
            "-z",
            "--untracked-files=all",
        ],
    )?;
    let references = command_output_bytes(
        &root,
        [
            "for-each-ref",
            "--format=%(refname):%(objectname)",
            "refs/heads",
            "refs/remotes",
            "refs/tags",
            "refs/stash",
        ],
    )?;
    let worktrees = command_output_bytes(&root, ["worktree", "list", "--porcelain"])?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    status.hash(&mut hasher);
    references.hash(&mut hasher);
    worktrees.hash(&mut hasher);

    for record in status
        .split(|byte| *byte == 0)
        .filter(|record| record.len() > 3)
    {
        let relative_path = String::from_utf8_lossy(&record[3..]);
        let path = root.join(relative_path.as_ref());
        path.hash(&mut hasher);
        if let Ok(metadata) = fs::metadata(path) {
            metadata.len().hash(&mut hasher);
            if let Ok(modified) = metadata.modified() {
                if let Ok(elapsed) = modified.duration_since(UNIX_EPOCH) {
                    elapsed.as_nanos().hash(&mut hasher);
                }
            }
        }
    }
    Ok(format!("{:016x}", hasher.finish()))
}

pub fn read_repository(selected_path: &str) -> Result<RepositorySnapshot, ApplicationError> {
    read_repository_with_commit_limit(selected_path, COMMIT_GRAPH_LIMIT)
}

pub fn read_repository_with_commit_limit(
    selected_path: &str,
    commit_limit: usize,
) -> Result<RepositorySnapshot, ApplicationError> {
    let root = repository_root(selected_path)?;
    let root_path = root.as_path();
    let root_text = root.to_string_lossy();
    let name = root_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(&root_text)
        .to_string();

    let stashes = parse_stashes(root_path);
    let (metadata, commits, files, structure, refs, commit_template) =
        std::thread::scope(|scope| {
            let metadata = scope.spawn(|| {
                let mut branch =
                    optional_git_output(root_path, &["symbolic-ref", "--short", "-q", "HEAD"])
                        .trim()
                        .to_string();
                if branch.is_empty() {
                    let short_hash =
                        optional_git_output(root_path, &["rev-parse", "--short", "HEAD"])
                            .trim()
                            .to_string();
                    branch = if short_hash.is_empty() {
                        "HEAD".into()
                    } else {
                        let exact_refs = optional_git_output(
                            root_path,
                            &[
                                "for-each-ref",
                                "--points-at",
                                "HEAD",
                                "--format=%(refname:short)",
                                "refs/heads",
                                "refs/remotes",
                            ],
                        );
                        exact_refs
                            .lines()
                            .map(str::trim)
                            .map(normalize_branch_name)
                            .find(|name| !name.is_empty())
                            .unwrap_or_else(|| format!("Detached @ {short_hash}"))
                    };
                }
                let remote = optional_git_output(root_path, &["remote", "get-url", "origin"])
                    .trim()
                    .to_string();
                let counts = optional_git_output(
                    root_path,
                    &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
                );
                let values: Vec<&str> = counts.split_whitespace().collect();
                let (ahead, behind) = values
                    .get(0..2)
                    .map(|values| {
                        (
                            values[0].parse().unwrap_or(0),
                            values[1].parse().unwrap_or(0),
                        )
                    })
                    .unwrap_or((0, 0));
                let superproject_path = superproject_working_tree(root_path);
                (branch, remote, ahead, behind, superproject_path)
            });
            let commits = scope.spawn(|| parse_commits(root_path, commit_limit, &stashes));
            let files = scope.spawn(|| {
                let incoming = incoming_changed_paths(root_path);
                let mut files = parse_changed_files(root_path);
                files.iter_mut().for_each(|file| {
                    file.incoming = incoming.contains(&file.path);
                });
                files
            });
            let structure =
                scope.spawn(|| (parse_worktrees(root_path), parse_submodules(root_path)));
            let refs = scope.spawn(|| {
                (
                    parse_branches(root_path),
                    parse_remote_branches(root_path),
                    parse_branch_tracking(root_path),
                    parse_tags(root_path),
                )
            });
            let commit_template = scope.spawn(|| parse_commit_template(root_path));
            (
                metadata.join().expect("repository metadata task panicked"),
                commits.join().expect("commit loading task panicked"),
                files.join().expect("working tree task panicked"),
                structure
                    .join()
                    .expect("repository structure task panicked"),
                refs.join().expect("repository refs task panicked"),
                commit_template
                    .join()
                    .expect("commit template task panicked"),
            )
        });
    let (branch, remote_text, ahead, behind, superproject_path) = metadata;
    let (worktrees, submodules) = structure;
    let (branches, remote_branches, branch_tracking, tags) = refs;

    Ok(RepositorySnapshot {
        name,
        path: root_text.to_string(),
        superproject_path,
        branch,
        default_branch: repository_default_branch(root_path),
        remote: (!remote_text.is_empty()).then_some(remote_text),
        ahead,
        behind,
        worktree_count: worktrees.len(),
        submodule_count: submodules.len(),
        commits,
        files,
        worktrees,
        submodules,
        branches,
        remote_branches,
        branch_tracking,
        tags,
        stashes,
        commit_template,
        undo_commit_message: None,
        operation: repository_operation(root_path),
    })
}

pub fn switch_repository_branch(
    repository_path: &str,
    branch: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let branch = branch.trim();
    if branch.is_empty() || !parse_branches(&root).iter().any(|item| item == branch) {
        return Err(ApplicationError::new("branch.missing").param("branch", branch.to_string()));
    }

    let locals = parse_local_branches(&root);
    if locals.iter().any(|item| item == branch) {
        return git_output_owned(&root, &["switch".into(), "--".into(), branch.into()]).map(|_| ());
    }

    let local_name = branch
        .split_once('/')
        .map(|(_, value)| value)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            ApplicationError::new("branch.createFromRemote").param("branch", branch.to_string())
        })?;
    if locals.iter().any(|item| item == local_name) {
        git_output_owned(
            &root,
            &["switch".into(), "--".into(), local_name.to_string()],
        )
        .map(|_| ())
    } else {
        git_output_owned(
            &root,
            &[
                "switch".into(),
                "--track".into(),
                "-c".into(),
                local_name.to_string(),
                branch.into(),
            ],
        )
        .map(|_| ())
    }
}

pub fn checkout_repository_reference(
    repository_path: &str,
    reference: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let reference = reference.trim();
    let commit = resolve_commit(&root, reference)?;
    git_output_owned(&root, &["switch".into(), "--detach".into(), commit]).map(|_| ())
}

pub fn create_repository_branch(
    repository_path: &str,
    branch: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let branch = branch.trim();
    if branch.is_empty() {
        return Err(ApplicationError::new("branch.nameRequired"));
    }
    git_output_owned(
        &root,
        &["check-ref-format".into(), "--branch".into(), branch.into()],
    )?;
    if parse_branches(&root).iter().any(|item| item == branch) {
        return Err(ApplicationError::new("branch.exists").param("branch", branch.to_string()));
    }
    git_output_owned(
        &root,
        &["branch".into(), "--".into(), branch.into(), "HEAD".into()],
    )
    .map(|_| ())
}

fn ensure_clean_worktree(root: &Path) -> Result<(), ApplicationError> {
    if git_output(root, &["status", "--porcelain"])?
        .trim()
        .is_empty()
    {
        Ok(())
    } else {
        Err(ApplicationError::new("worktree.cleanRequired"))
    }
}

pub fn merge_repository_reference(
    repository_path: &str,
    reference: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let reference = reference.trim();
    resolve_commit(&root, reference)?;
    let merge_result = git_output_owned(
        &root,
        &[
            "merge".into(),
            "--no-edit".into(),
            "--".into(),
            reference.into(),
        ],
    );
    // Git treats submodule pointers as unmerged index entries. Resolve only
    // those entries automatically; regular file conflicts remain for review.
    match merge_result {
        Ok(_) => Ok(()),
        Err(merge_error) => match resolve_gitlink_conflicts_local(repository_path) {
            Ok(resolved) if resolved > 0 && unresolved_paths(&root).is_empty() => {
                continue_repository_operation(repository_path)
            }
            Ok(_) => Err(merge_error),
            Err(gitlink_error) => Err(ApplicationError::new("conflict.gitlinkResolution")
                .cause(merge_error)
                .cause(gitlink_error)),
        },
    }
}

pub fn cherry_pick_repository_commit(
    repository_path: &str,
    commit: &str,
) -> Result<(), ApplicationError> {
    cherry_pick_repository_commit_with_mainline(repository_path, commit, None)
}

pub fn cherry_pick_repository_commit_with_mainline(
    repository_path: &str,
    commit: &str,
    mainline: Option<usize>,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let commit = resolve_commit(&root, commit.trim())?;
    let parent_count = git_output_owned(
        &root,
        &[
            "rev-list".into(),
            "--parents".into(),
            "-n".into(),
            "1".into(),
            commit.clone(),
        ],
    )?
    .split_whitespace()
    .count()
    .saturating_sub(1);
    let mut args = vec!["cherry-pick".into()];
    if parent_count > 1 {
        let mainline =
            mainline.ok_or_else(|| ApplicationError::new("operation.mainlineRequired"))?;
        if !(1..=parent_count).contains(&mainline) {
            return Err(ApplicationError::new("operation.mainlineInvalid")
                .param("parent_count", parent_count));
        }
        args.push("-m".into());
        args.push(mainline.to_string());
    } else if mainline.is_some() {
        return Err(ApplicationError::new("operation.mainlineUnexpected"));
    }
    args.extend(["--".into(), commit]);
    match git_output_owned(&root, &args) {
        Ok(_) => Ok(()),
        Err(error)
            if error
                .diagnostic_text()
                .to_ascii_lowercase()
                .contains("cherry-pick is now empty") =>
        {
            // A duplicate or already-applied commit leaves CHERRY_PICK_HEAD behind even
            // though there is nothing to resolve. Treat it as a successful no-op.
            git_output_owned(&root, &["cherry-pick".into(), "--skip".into()]).map(|_| ())
        }
        Err(error) => {
            // A gitlink has no mergeable file content. Keep the current branch's
            // checked-out pointer and stage it, while leaving regular conflicts
            // unresolved for the operation panel.
            match resolve_gitlink_conflicts_local(repository_path) {
                Ok(_) => Err(error),
                Err(gitlink_error) => Err(ApplicationError::new("conflict.gitlinkResolution")
                    .cause(error)
                    .cause(gitlink_error)),
            }
        }
    }
}

pub fn pull_repository_branch(repository_path: &str, branch: &str) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let branch = branch.trim();
    if branch.is_empty() || !parse_branches(&root).iter().any(|item| item == branch) {
        return Err(ApplicationError::new("branch.missing").param("branch", branch.to_string()));
    }

    let locals = parse_local_branches(&root);
    if !locals.iter().any(|item| item == branch) {
        let (remote, remote_branch) = branch
            .split_once('/')
            .filter(|(remote, remote_branch)| !remote.is_empty() && !remote_branch.is_empty())
            .ok_or_else(|| {
                ApplicationError::new("branch.remoteInvalid").param("branch", branch.to_string())
            })?;
        return git_output_owned(
            &root,
            &["fetch".into(), remote.into(), remote_branch.into()],
        )
        .map(|_| ());
    }

    let ref_name = format!("refs/heads/{branch}");
    let upstream = git_output_owned(
        &root,
        &[
            "for-each-ref".into(),
            "--format=%(upstream:short)".into(),
            ref_name,
        ],
    )?
    .trim()
    .to_string();
    let (remote, remote_branch) = upstream
        .split_once('/')
        .filter(|(remote, remote_branch)| !remote.is_empty() && !remote_branch.is_empty())
        .ok_or_else(|| {
            ApplicationError::new("branch.upstreamMissing").param("branch", branch.to_string())
        })?;
    git_output_owned(
        &root,
        &["fetch".into(), remote.into(), remote_branch.into()],
    )?;

    let current = optional_git_output(&root, &["branch", "--show-current"])
        .trim()
        .to_string();
    if current == branch {
        let incoming = incoming_changed_paths(&root);
        let stash_paths = stashable_changed_paths(&root);
        let has_overlap = stash_paths.iter().any(|path| incoming.contains(path));
        let mut auto_stashed = false;
        if has_overlap {
            let stash_count =
                optional_git_output(&root, &["reflog", "show", "--format=%H", "refs/stash"])
                    .lines()
                    .count();
            let args = vec![
                "stash".into(),
                "push".into(),
                "--include-untracked".into(),
                "-m".into(),
                format!("Branchline automatic stash: pull {branch}"),
            ];
            with_gitlinks_excluded_from_stash(&root, || git_output_owned(&root, &args))?;
            auto_stashed =
                optional_git_output(&root, &["reflog", "show", "--format=%H", "refs/stash"])
                    .lines()
                    .count()
                    > stash_count;
            if !auto_stashed {
                return Err(ApplicationError::new("pull.autoStashFailed"));
            }
        }
        let merge_result = git_output_owned(
            &root,
            &["merge".into(), "--ff-only".into(), "--".into(), upstream],
        );
        if let Err(error) = merge_result {
            if auto_stashed {
                return match git_output_owned(
                    &root,
                    &[
                        "stash".into(),
                        "pop".into(),
                        "--index".into(),
                        "stash@{0}".into(),
                    ],
                ) {
                    Ok(_) => Err(ApplicationError::new("pull.changesRestored").cause(error)),
                    Err(restore_error) => Err(ApplicationError::new("pull.restoreFailed")
                        .cause(error)
                        .cause(restore_error)),
                };
            }
            return Err(error);
        }
        if auto_stashed {
            git_output_owned(
                &root,
                &[
                    "stash".into(),
                    "pop".into(),
                    "--index".into(),
                    "stash@{0}".into(),
                ],
            )
            .map_err(|error| ApplicationError::new("pull.restoreConflict").cause(error))?;
        }
        return Ok(());
    }
    if !git_success(&root, &["merge-base", "--is-ancestor", branch, &upstream]) {
        return Err(ApplicationError::new("branch.unpushed").param("branch", branch.to_string()));
    }
    git_output_owned(
        &root,
        &[
            "branch".into(),
            "-f".into(),
            "--".into(),
            branch.into(),
            upstream,
        ],
    )
    .map(|_| ())
}

// Fetch already updated upstream refs. Never check out or merge a branch here.
pub fn fast_forward_repository_branch(
    repository_path: &str,
    branch: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let branch = branch.trim();
    let local_ref = format!("refs/heads/{branch}");
    if branch.is_empty() || !git_success(&root, &["show-ref", "--verify", "--quiet", &local_ref]) {
        return Err(
            ApplicationError::new("branch.localMissing").param("branch", branch.to_string())
        );
    }
    if optional_git_output(&root, &["branch", "--show-current"]).trim() == branch {
        return Err(ApplicationError::new("branch.checkedOut").param("branch", branch.to_string()));
    }
    let upstream = git_output(&root, &["for-each-ref", "--format=%(upstream)", &local_ref])?
        .trim()
        .to_string();
    if upstream.is_empty() {
        return Err(
            ApplicationError::new("branch.upstreamMissing").param("branch", branch.to_string())
        );
    }
    if !git_success(
        &root,
        &["merge-base", "--is-ancestor", &local_ref, &upstream],
    ) {
        return Err(
            ApplicationError::new("branch.cannotFastForward").param("branch", branch.to_string())
        );
    }
    // Git also refuses branches checked out in another worktree, or checked out while this ran.
    git_output(&root, &["branch", "-f", "--", branch, &upstream]).map(|_| ())
}

pub fn push_repository(repository_path: &str) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let branch = git_output(&root, &["branch", "--show-current"])?
        .trim()
        .to_string();
    if branch.is_empty() {
        return Err(ApplicationError::new("push.detached"));
    }
    let ref_name = format!("refs/heads/{branch}");
    let upstream = git_output_owned(
        &root,
        &[
            "for-each-ref".into(),
            "--format=%(upstream:short)".into(),
            ref_name,
        ],
    )?
    .trim()
    .to_string();
    if upstream.is_empty() {
        if optional_git_output(&root, &["remote", "get-url", "origin"])
            .trim()
            .is_empty()
        {
            return Err(ApplicationError::new("repository.originMissing"));
        }
        return git_output_owned(
            &root,
            &[
                "push".into(),
                "--set-upstream".into(),
                "origin".into(),
                branch,
            ],
        )
        .map(|_| ());
    }
    git_output(&root, &["push"]).map(|_| ())
}

pub fn push_repository_branch(repository_path: &str, branch: &str) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let local_ref = format!("refs/heads/{branch}");
    if !git_success(&root, &["show-ref", "--verify", "--quiet", &local_ref]) {
        return Err(ApplicationError::new("branch.localMissing").param("branch", branch));
    }
    let upstream = git_output(
        &root,
        &[
            "for-each-ref",
            "--format=%(upstream:remotename)%00%(upstream:remoteref)",
            &local_ref,
        ],
    )?;
    if let Some((remote, remote_ref)) = upstream
        .lines()
        .next()
        .and_then(|line| line.split_once('\0'))
    {
        if !remote.is_empty() && !remote_ref.is_empty() {
            let refspec = format!("{local_ref}:{remote_ref}");
            return git_output(&root, &["push", "--", remote, &refspec]).map(|_| ());
        }
    }
    if optional_git_output(&root, &["remote", "get-url", "origin"])
        .trim()
        .is_empty()
    {
        return Err(ApplicationError::new("repository.originMissing"));
    }
    let refspec = format!("{local_ref}:{local_ref}");
    git_output(&root, &["push", "--set-upstream", "--", "origin", &refspec]).map(|_| ())
}

pub fn push_repository_tag(repository_path: &str, tag: &str) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let tag = tag.trim();
    let tag_ref = format!("refs/tags/{tag}");
    git_output_owned(&root, &["check-ref-format".into(), tag_ref.clone()])?;
    if !git_success(&root, &["show-ref", "--verify", "--quiet", &tag_ref]) {
        return Err(ApplicationError::new("tag.localMissing").param("tag", tag));
    }
    if optional_git_output(&root, &["remote", "get-url", "origin"])
        .trim()
        .is_empty()
    {
        return Err(ApplicationError::new("repository.originMissing"));
    }
    git_output_owned(
        &root,
        &[
            "push".into(),
            "--".into(),
            "origin".into(),
            format!("{tag_ref}:{tag_ref}"),
        ],
    )
    .map(|_| ())
}

pub fn push_repository_tags(repository_path: &str) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    if optional_git_output(&root, &["remote", "get-url", "origin"])
        .trim()
        .is_empty()
    {
        return Err(ApplicationError::new("repository.originMissing"));
    }
    git_output(&root, &["push", "--tags", "--", "origin"]).map(|_| ())
}

pub fn reset_repository_to_commit(
    repository_path: &str,
    commit: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let commit = resolve_commit(&root, commit.trim())?;
    if repository_operation(&root).is_some() {
        return Err(ApplicationError::new("operation.resetBlocked"));
    }
    git_output_owned(&root, &["reset".into(), "--hard".into(), commit]).map(|_| ())
}

pub fn undo_last_commit(repository_path: &str) -> Result<String, ApplicationError> {
    let root = repository_root(repository_path)?;
    let message = git_output(&root, &["show", "-s", "--format=%B", "HEAD"])?;
    let parent = git_output(&root, &["rev-parse", "HEAD^"])
        .map_err(|_| ApplicationError::new("commit.parentMissing"))?
        .trim()
        .to_string();
    git_output_owned(&root, &["reset".into(), "--mixed".into(), parent]).map(|_| message)
}

pub fn revert_repository_commit(
    repository_path: &str,
    commit: &str,
    mainline: Option<usize>,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let commit = resolve_commit(&root, commit.trim())?;
    let parent_count = git_output_owned(
        &root,
        &[
            "rev-list".into(),
            "--parents".into(),
            "-n".into(),
            "1".into(),
            commit.clone(),
        ],
    )?
    .split_whitespace()
    .count()
    .saturating_sub(1);
    let mut args = vec!["revert".into(), "--no-edit".into()];
    if parent_count > 1 {
        let mainline =
            mainline.ok_or_else(|| ApplicationError::new("operation.mainlineRequired"))?;
        if !(1..=parent_count).contains(&mainline) {
            return Err(ApplicationError::new("operation.mainlineInvalid")
                .param("parent_count", parent_count));
        }
        args.push("-m".into());
        args.push(mainline.to_string());
    } else if mainline.is_some() {
        return Err(ApplicationError::new("operation.mainlineUnexpected"));
    }
    args.extend(["--".into(), commit]);
    git_output_owned(&root, &args).map(|_| ())
}

pub fn rebase_repository_onto(repository_path: &str, commit: &str) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let commit = resolve_commit(&root, commit.trim())?;
    ensure_clean_worktree(&root)?;
    git_output_owned(&root, &["rebase".into(), commit]).map(|_| ())
}

pub fn create_repository_tag(
    repository_path: &str,
    tag: &str,
    commit: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let tag = tag.trim();
    if tag.is_empty() {
        return Err(ApplicationError::new("tag.nameRequired"));
    }
    git_output_owned(
        &root,
        &["check-ref-format".into(), format!("refs/tags/{tag}")],
    )?;
    if git_success(
        &root,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/tags/{tag}"),
        ],
    ) {
        return Err(ApplicationError::new("tag.exists").param("tag", tag.to_string()));
    }
    let commit = resolve_commit(&root, commit.trim())?;
    git_output_owned(&root, &["tag".into(), tag.into(), commit]).map(|_| ())
}

pub fn delete_repository_branch(
    repository_path: &str,
    branch: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let branch = branch.trim();
    if branch.is_empty() || !parse_branches(&root).iter().any(|item| item == branch) {
        return Err(ApplicationError::new("branch.missing").param("branch", branch.to_string()));
    }
    let locals = parse_local_branches(&root);
    if locals.iter().any(|item| item == branch) {
        let current = optional_git_output(&root, &["branch", "--show-current"])
            .trim()
            .to_string();
        if current == branch {
            return Err(
                ApplicationError::new("branch.deleteCurrent").param("branch", branch.to_string())
            );
        }
        return git_output_owned(
            &root,
            &["branch".into(), "-D".into(), "--".into(), branch.into()],
        )
        .map(|_| ());
    }
    let (remote, remote_branch) = branch
        .split_once('/')
        .filter(|(remote, remote_branch)| !remote.is_empty() && !remote_branch.is_empty())
        .ok_or_else(|| {
            ApplicationError::new("branch.remoteInvalid").param("branch", branch.to_string())
        })?;
    git_output_owned(
        &root,
        &[
            "push".into(),
            "--delete".into(),
            remote.into(),
            remote_branch.into(),
        ],
    )
    .map(|_| ())
}

fn parse_comparison_files(
    path: &Path,
    range: &str,
) -> Result<Vec<RepositoryFile>, ApplicationError> {
    let numstat = git_output_owned(
        path,
        &[
            "-c".into(),
            "core.quotepath=false".into(),
            "diff".into(),
            "--numstat".into(),
            range.into(),
            "--".into(),
        ],
    )?;
    let status = git_output_owned(
        path,
        &[
            "-c".into(),
            "core.quotepath=false".into(),
            "diff".into(),
            "--name-status".into(),
            range.into(),
            "--".into(),
        ],
    )?;
    Ok(parse_repository_files(&numstat, &status))
}

fn parse_repository_files(numstat: &str, status: &str) -> Vec<RepositoryFile> {
    let mut stats = HashMap::new();
    for line in numstat.lines() {
        let columns: Vec<&str> = line.splitn(3, '\t').collect();
        if columns.len() == 3 {
            stats.insert(
                columns[2].to_string(),
                (
                    columns[0].parse::<usize>().unwrap_or(0),
                    columns[1].parse::<usize>().unwrap_or(0),
                ),
            );
        }
    }
    status
        .lines()
        .filter_map(|line| {
            let columns: Vec<&str> = line.split('\t').collect();
            if columns.len() < 2 {
                return None;
            }
            let status = columns[0];
            let file_path = if status.starts_with('R') || status.starts_with('C') {
                columns.get(2).copied().unwrap_or(columns[1])
            } else {
                columns[1]
            };
            let kind = status.chars().next().unwrap_or('M').to_string();
            let (add, del) = stats.get(file_path).copied().unwrap_or((0, 0));
            Some(RepositoryFile {
                path: file_path.to_string(),
                r#type: kind,
                add,
                del,
                staged_add: 0,
                staged_del: 0,
                unstaged_add: 0,
                unstaged_del: 0,
                staged: false,
                unstaged: false,
                incoming: false,
            })
        })
        .collect()
}

pub fn compare_repository_refs(
    repository_path: &str,
    base: &str,
    target: &str,
) -> Result<RepositoryComparison, ApplicationError> {
    let root = repository_root(repository_path)?;
    let base_hash = resolve_commit(&root, base)?;
    let target_hash = resolve_commit(&root, target)?;
    let commit_range = format!("{base_hash}...{target_hash}");
    let diff_range = format!("{base_hash}..{target_hash}");
    let counts = git_output_owned(
        &root,
        &[
            "rev-list".into(),
            "--left-right".into(),
            "--count".into(),
            commit_range,
        ],
    )?;
    let values: Vec<usize> = counts
        .split_whitespace()
        .map(|value| value.parse().unwrap_or(0))
        .collect();
    Ok(RepositoryComparison {
        base: base.to_string(),
        target: target.to_string(),
        ahead: values.get(1).copied().unwrap_or(0),
        behind: values.first().copied().unwrap_or(0),
        files: parse_comparison_files(&root, &diff_range)?,
    })
}

pub fn load_merge_queue(repository_path: &str) -> Result<MergeQueueSnapshot, ApplicationError> {
    let root = repository_root(repository_path)?;
    let current_branch = git_output(&root, &["branch", "--show-current"])?
        .trim()
        .to_string();
    if current_branch.is_empty() {
        return Err(ApplicationError::new("merge.detached"));
    }

    let mut candidates = Vec::new();
    for branch in parse_local_branches(&root) {
        if branch == current_branch {
            continue;
        }
        let range = format!("{current_branch}...{branch}");
        let counts = git_output_owned(
            &root,
            &[
                "rev-list".into(),
                "--left-right".into(),
                "--count".into(),
                range,
            ],
        )?;
        let values: Vec<usize> = counts
            .split_whitespace()
            .map(|value| value.parse().unwrap_or(0))
            .collect();
        candidates.push(MergeCandidate {
            branch: branch.clone(),
            ahead: values.get(1).copied().unwrap_or(0),
            behind: values.first().copied().unwrap_or(0),
            merged: git_success(
                &root,
                &["merge-base", "--is-ancestor", &branch, &current_branch],
            ),
        });
    }
    candidates.sort_by(|left, right| {
        right
            .ahead
            .cmp(&left.ahead)
            .then_with(|| left.branch.cmp(&right.branch))
    });

    let conflicts = optional_git_output(
        &root,
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "--name-only",
            "--diff-filter=U",
        ],
    )
    .lines()
    .map(str::trim)
    .filter(|path| !path.is_empty())
    .map(ToString::to_string)
    .collect();
    Ok(MergeQueueSnapshot {
        current_branch,
        conflicts,
        candidates,
    })
}

fn validated_stash_reference(reference: &str) -> Result<&str, ApplicationError> {
    let reference = reference.trim();
    let index = reference
        .strip_prefix("stash@{")
        .and_then(|value| value.strip_suffix('}'))
        .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()));
    index
        .map(|_| reference)
        .ok_or_else(|| ApplicationError::new("stash.referenceInvalid"))
}

pub fn create_repository_stash(
    repository_path: &str,
    message: &str,
    include_untracked: bool,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let stash_paths = stashable_changed_paths(&root);
    if stash_paths.is_empty() {
        return Err(ApplicationError::new("stash.noChanges"));
    }
    let mut args = vec!["stash".to_string(), "push".to_string()];
    if include_untracked {
        args.push("--include-untracked".into());
    }
    if !message.trim().is_empty() {
        args.push("-m".into());
        args.push(message.trim().to_string());
    }
    with_gitlinks_excluded_from_stash(&root, || git_output_owned(&root, &args)).map(|_| ())
}

pub fn create_scoped_repository_stash(
    repository_path: &str,
    scope: &str,
    message: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let gitlinks = gitlink_paths(&root);
    let stash_paths: Vec<String> = parse_changed_files(&root)
        .into_iter()
        .filter(|file| !gitlinks.contains(&file.path))
        .filter(|file| match scope.trim() {
            "staged" => file.staged,
            "unstaged" => file.unstaged,
            _ => false,
        })
        .map(|file| file.path)
        .collect();
    let mut args = vec!["stash".to_string(), "push".to_string()];
    match scope.trim() {
        "staged" => {
            if stash_paths.is_empty() {
                return Err(ApplicationError::new("stash.noStagedChanges"));
            }
            args.push("--staged".into());
        }
        "unstaged" => {
            if stash_paths.is_empty() {
                return Err(ApplicationError::new("stash.noUnstagedChanges"));
            }
            args.push("--keep-index".into());
            args.push("--include-untracked".into());
        }
        _ => return Err(ApplicationError::new("stash.scopeInvalid")),
    }
    if !message.trim().is_empty() {
        args.push("-m".into());
        args.push(message.trim().to_string());
    }
    with_gitlinks_excluded_from_stash(&root, || git_output_owned(&root, &args)).map(|_| ())
}

pub fn apply_repository_stash(
    repository_path: &str,
    reference: &str,
    pop: bool,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let reference = validated_stash_reference(reference)?;
    git_output_owned(
        &root,
        &[
            "stash".into(),
            if pop { "pop" } else { "apply" }.into(),
            "--index".into(),
            reference.into(),
        ],
    )
    .map(|_| ())
}

pub fn drop_repository_stash(
    repository_path: &str,
    reference: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let reference = validated_stash_reference(reference)?;
    git_output_owned(&root, &["stash".into(), "drop".into(), reference.into()]).map(|_| ())
}

fn files_from_diff_outputs(numstat: &str, status: &str) -> Vec<RepositoryFile> {
    let mut stats: HashMap<String, (usize, usize)> = HashMap::new();
    for line in numstat.lines() {
        let columns: Vec<&str> = line.splitn(3, '\t').collect();
        if columns.len() == 3 {
            stats.insert(
                columns[2].to_string(),
                (
                    columns[0].parse::<usize>().unwrap_or(0),
                    columns[1].parse::<usize>().unwrap_or(0),
                ),
            );
        }
    }
    status
        .lines()
        .filter_map(|line| {
            let columns: Vec<&str> = line.split('\t').collect();
            if columns.len() < 2 {
                return None;
            }
            let status = columns[0];
            let file_path = if status.starts_with('R') || status.starts_with('C') {
                columns.get(2).copied().unwrap_or(columns[1])
            } else {
                columns[1]
            };
            let (add, del) = stats.get(file_path).copied().unwrap_or((0, 0));
            Some(RepositoryFile {
                path: file_path.to_string(),
                r#type: status.chars().next().unwrap_or('M').to_string(),
                add,
                del,
                staged_add: 0,
                staged_del: 0,
                unstaged_add: 0,
                unstaged_del: 0,
                staged: false,
                unstaged: false,
                incoming: false,
            })
        })
        .collect()
}

pub fn load_stash_files(
    repository_path: &str,
    reference: &str,
) -> Result<Vec<RepositoryFile>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let reference = validated_stash_reference(reference)?;
    resolve_commit(&root, reference)?;
    let base = format!("{reference}^1");
    let tracked_numstat = git_output_owned(
        &root,
        &[
            "-c".into(),
            "core.quotepath=false".into(),
            "diff".into(),
            "--numstat".into(),
            base.clone(),
            reference.into(),
            "--".into(),
        ],
    )?;
    let tracked_status = git_output_owned(
        &root,
        &[
            "-c".into(),
            "core.quotepath=false".into(),
            "diff".into(),
            "--name-status".into(),
            base,
            reference.into(),
            "--".into(),
        ],
    )?;
    let mut files = files_from_diff_outputs(&tracked_numstat, &tracked_status);

    let untracked = format!("{reference}^3");
    if resolve_commit(&root, &untracked).is_ok() {
        let untracked_numstat = git_output_owned(
            &root,
            &[
                "-c".into(),
                "core.quotepath=false".into(),
                "show".into(),
                "--format=".into(),
                "--numstat".into(),
                untracked.clone(),
                "--".into(),
            ],
        )?;
        let untracked_status = git_output_owned(
            &root,
            &[
                "-c".into(),
                "core.quotepath=false".into(),
                "show".into(),
                "--format=".into(),
                "--name-status".into(),
                untracked,
                "--".into(),
            ],
        )?;
        for file in files_from_diff_outputs(&untracked_numstat, &untracked_status) {
            if !files.iter().any(|existing| existing.path == file.path) {
                files.push(file);
            }
        }
    }
    Ok(files)
}

pub fn load_stash_file_diff(
    repository_path: &str,
    reference: &str,
    file_path: &str,
    show_whitespace: bool,
) -> Result<Vec<DiffLine>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let reference = validated_stash_reference(reference)?;
    let file_path = validated_file_path(file_path)?;
    resolve_commit(&root, reference)?;
    let base = format!("{reference}^1");
    let mut tracked_args = vec![
        "-c".into(),
        "core.quotepath=false".into(),
        "diff".into(),
        "--no-color".into(),
        base,
        reference.into(),
        "--unified=100000".into(),
    ];
    tracked_args.push("--".into());
    tracked_args.push(file_path.clone());
    let tracked = git_output_owned(&root, &tracked_args)?;
    let rows = parse_diff_text(&tracked, show_whitespace);
    if !rows.is_empty() {
        return Ok(rows);
    }

    let untracked = format!("{reference}^3");
    if resolve_commit(&root, &untracked).is_err() {
        return Ok(Vec::new());
    }
    let mut untracked_args = vec![
        "-c".into(),
        "core.quotepath=false".into(),
        "show".into(),
        "--format=".into(),
        "--no-color".into(),
        untracked,
        "--unified=100000".into(),
    ];
    untracked_args.push("--".into());
    untracked_args.push(file_path);
    let diff = git_output_owned(&root, &untracked_args)?;
    Ok(parse_diff_text(&diff, show_whitespace))
}

fn validated_file_args(file_paths: &[String]) -> Result<Vec<String>, ApplicationError> {
    if file_paths.is_empty() {
        return Err(ApplicationError::new("file.selectionRequired"));
    }
    for file_path in file_paths {
        let path = Path::new(file_path);
        if path.is_absolute()
            || path
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return Err(ApplicationError::new("file.outsideRepositoryPath")
                .param("file_path", file_path.to_string()));
        }
    }
    Ok(file_paths.to_vec())
}

fn validated_file_path(file_path: &str) -> Result<String, ApplicationError> {
    validated_file_args(&[file_path.to_string()]).map(|mut values| values.remove(0))
}

pub fn stage_files(
    repository_path: &str,
    file_paths: &[String],
    force: bool,
) -> Result<Vec<RepositoryFile>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_paths = validated_file_args(file_paths)?;
    if !force {
        let unresolved: HashSet<_> = unresolved_paths(&root).into_iter().collect();
        for file_path in file_paths.iter().filter(|path| unresolved.contains(*path)) {
            let target = repository_file_target(&root, file_path)?;
            if fs::read_to_string(&target)
                .ok()
                .is_some_and(|content| has_conflict_markers(&content))
            {
                return Err(ApplicationError::new("conflict.resolveAll")
                    .param("file_path", file_path.to_string()));
            }
        }
    }
    git_with_literal_paths(&root, &["add"], &file_paths)?;
    Ok(parse_changed_files(&root))
}

fn git_with_literal_paths(
    root: &Path,
    command: &[&str],
    paths: &[String],
) -> Result<(), ApplicationError> {
    let args = ["--literal-pathspecs"]
        .into_iter()
        .chain(command.iter().copied())
        .chain(["--pathspec-from-file=-", "--pathspec-file-nul"])
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    command_output_with_input(root, &args, Some(&input)).map(|_| ())
}

pub fn stage_patch(
    repository_path: &str,
    patch: &str,
) -> Result<Vec<RepositoryFile>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let mut patch = patch.trim_start_matches('\u{feff}').to_string();
    if patch.trim().is_empty() {
        return Err(ApplicationError::new("patch.stageSelectionRequired"));
    }
    if patch.contains("new file mode 100644") {
        if let Some(path) = patch.lines().find_map(|line| line.strip_prefix("+++ b/")) {
            if git_success(&root, &["ls-files", "--error-unmatch", "--", path]) {
                patch = patch
                    .replace("new file mode 100644\n", "")
                    .replace("--- /dev/null\n", &format!("--- a/{path}\n"));
            }
        }
    }
    let mut file_count = 0;
    for line in patch.lines() {
        let path = line
            .strip_prefix("+++ b/")
            .or_else(|| line.strip_prefix("--- a/"));
        if let Some(path) = path {
            validated_file_path(path)?;
            file_count += 1;
        }
    }
    if file_count == 0 {
        return Err(ApplicationError::new("patch.stagePathRequired"));
    }
    git_apply_cached(&root, &patch, false)?;
    Ok(parse_changed_files(&root))
}

pub fn stage_non_whitespace_patch(
    repository_path: &str,
    patch: &str,
) -> Result<Vec<RepositoryFile>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let patch = patch.trim_start_matches('\u{feff}');
    if patch.trim().is_empty() {
        return Err(ApplicationError::new("patch.stageSelectionRequired"));
    }
    let mut file_count = 0;
    for line in patch.lines() {
        if let Some(path) = line
            .strip_prefix("+++ b/")
            .or_else(|| line.strip_prefix("--- a/"))
        {
            validated_file_path(path)?;
            file_count += 1;
        }
    }
    if file_count == 0 {
        return Err(ApplicationError::new("patch.stagePathRequired"));
    }
    git_apply_cached_ignoring_whitespace(&root, patch)?;
    Ok(parse_changed_files(&root))
}

pub fn restore_patch(
    repository_path: &str,
    patch: &str,
) -> Result<Vec<RepositoryFile>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let patch = patch.trim_start_matches('\u{feff}');
    if patch.trim().is_empty() {
        return Err(ApplicationError::new("patch.restoreSelectionRequired"));
    }
    let mut file_path = None;
    for line in patch.lines() {
        if let Some(path) = line.strip_prefix("+++ b/") {
            validated_file_path(path)?;
            file_path = Some(path.to_string());
        } else if let Some(path) = line.strip_prefix("--- a/") {
            validated_file_path(path)?;
            file_path = Some(path.to_string());
        }
    }
    let file_path = file_path.ok_or_else(|| ApplicationError::new("patch.restorePathRequired"))?;
    git_apply_reverse(&root, patch)?;
    let tracked = git_success(&root, &["ls-files", "--error-unmatch", "--", &file_path]);
    if !tracked {
        let target = root.join(&file_path);
        if target.is_file()
            && std::fs::read_to_string(&target)
                .map(|content| content.is_empty())
                .unwrap_or(false)
        {
            let _ = std::fs::remove_file(target);
        }
    }
    Ok(parse_changed_files(&root))
}

pub fn unstage_patch(
    repository_path: &str,
    patch: &str,
) -> Result<Vec<RepositoryFile>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let patch = patch.trim_start_matches('\u{feff}');
    if patch.trim().is_empty() {
        return Err(ApplicationError::new("patch.unstageSelectionRequired"));
    }
    let mut file_count = 0;
    for line in patch.lines() {
        if let Some(path) = line
            .strip_prefix("+++ b/")
            .or_else(|| line.strip_prefix("--- a/"))
        {
            validated_file_path(path)?;
            file_count += 1;
        }
    }
    if file_count == 0 {
        return Err(ApplicationError::new("patch.unstagePathRequired"));
    }
    // Reversing a deletion recreates the index entry with its committed mode.
    let mut patch = patch.to_string();
    if patch.contains("deleted file mode 100644\n") {
        if let Some(path) = patch.lines().find_map(|line| line.strip_prefix("--- a/")) {
            if let Ok(entry) = git_output(&root, &["ls-tree", "HEAD", "--", path]) {
                if let Some(mode @ ("100644" | "100755" | "120000")) =
                    entry.split_whitespace().next()
                {
                    patch = patch.replace(
                        "deleted file mode 100644\n",
                        &format!("deleted file mode {mode}\n"),
                    );
                }
            }
        }
    }
    git_apply_cached(&root, &patch, true)?;
    Ok(parse_changed_files(&root))
}

pub fn unstage_files(
    repository_path: &str,
    file_paths: &[String],
) -> Result<Vec<RepositoryFile>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_paths = validated_file_args(file_paths)?;
    if git_with_literal_paths(&root, &["restore", "--staged"], &file_paths).is_err() {
        git_with_literal_paths(&root, &["reset", "HEAD"], &file_paths)?;
    }
    Ok(parse_changed_files(&root))
}

pub fn discard_worktree_files(
    repository_path: &str,
    file_paths: &[String],
) -> Result<Vec<RepositoryFile>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_paths = validated_file_args(file_paths)?;
    let mut tracked_args = vec![
        "-c".to_string(),
        "core.quotepath=false".to_string(),
        "ls-files".to_string(),
        "-z".to_string(),
        "--".to_string(),
    ];
    tracked_args.extend(file_paths.iter().cloned());
    let tracked: HashSet<String> = git_output_owned(&root, &tracked_args)?
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(ToString::to_string)
        .collect();
    let (tracked_paths, untracked_paths): (Vec<_>, Vec<_>) = file_paths
        .into_iter()
        .partition(|path| tracked.contains(path));

    if !tracked_paths.is_empty() {
        let mut restore_args = vec![
            "restore".to_string(),
            "--worktree".to_string(),
            "--".to_string(),
        ];
        restore_args.extend(tracked_paths);
        git_output_owned(&root, &restore_args)?;
    }
    if !untracked_paths.is_empty() {
        let mut clean_args = vec![
            "clean".to_string(),
            "-f".to_string(),
            "-d".to_string(),
            "--".to_string(),
        ];
        clean_args.extend(untracked_paths);
        git_output_owned(&root, &clean_args)?;
    }

    Ok(parse_changed_files(&root))
}

pub fn load_commit_stats(
    repository_path: &str,
    commit: &str,
) -> Result<RepositoryCommitStats, ApplicationError> {
    let root = repository_root(repository_path)?;
    let hash = resolve_commit(&root, commit.trim())?;
    let parent_line = git_output_owned(
        &root,
        &[
            "rev-list".into(),
            "--parents".into(),
            "-n".into(),
            "1".into(),
            hash.clone(),
        ],
    )?;
    let parent = parent_line
        .split_whitespace()
        .nth(1)
        .map(ToString::to_string);
    let output = if let Some(parent) = parent {
        git_output_owned(
            &root,
            &[
                "diff".into(),
                "--numstat".into(),
                "--no-renames".into(),
                parent,
                hash.clone(),
                "--".into(),
            ],
        )?
    } else {
        git_output_owned(
            &root,
            &[
                "show".into(),
                "--format=".into(),
                "--numstat".into(),
                "--no-renames".into(),
                hash.clone(),
                "--".into(),
            ],
        )?
    };
    let mut files = 0usize;
    let mut additions = 0usize;
    let mut deletions = 0usize;
    for line in output.lines() {
        let columns: Vec<&str> = line.splitn(3, '\t').collect();
        if columns.len() != 3 {
            continue;
        }
        files += 1;
        additions += columns[0].parse::<usize>().unwrap_or(0);
        deletions += columns[1].parse::<usize>().unwrap_or(0);
    }
    Ok(RepositoryCommitStats {
        hash,
        files,
        additions,
        deletions,
    })
}

pub fn load_commit_files(
    repository_path: &str,
    commit: &str,
) -> Result<Vec<RepositoryFile>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let hash = resolve_commit(&root, commit.trim())?;
    let parent_line = git_output_owned(
        &root,
        &[
            "rev-list".into(),
            "--parents".into(),
            "-n".into(),
            "1".into(),
            hash.clone(),
        ],
    )?;
    let parent = parent_line
        .split_whitespace()
        .nth(1)
        .map(ToString::to_string);
    let (numstat, status) = if let Some(parent) = parent {
        (
            git_output_owned(
                &root,
                &[
                    "-c".into(),
                    "core.quotepath=false".into(),
                    "diff".into(),
                    "--numstat".into(),
                    "--find-renames".into(),
                    parent.clone(),
                    hash.clone(),
                    "--".into(),
                ],
            )?,
            git_output_owned(
                &root,
                &[
                    "-c".into(),
                    "core.quotepath=false".into(),
                    "diff".into(),
                    "--name-status".into(),
                    "--find-renames".into(),
                    parent,
                    hash,
                    "--".into(),
                ],
            )?,
        )
    } else {
        (
            git_output_owned(
                &root,
                &[
                    "-c".into(),
                    "core.quotepath=false".into(),
                    "show".into(),
                    "--format=".into(),
                    "--numstat".into(),
                    "--find-renames".into(),
                    hash.clone(),
                    "--".into(),
                ],
            )?,
            git_output_owned(
                &root,
                &[
                    "-c".into(),
                    "core.quotepath=false".into(),
                    "show".into(),
                    "--format=".into(),
                    "--name-status".into(),
                    "--find-renames".into(),
                    hash,
                    "--".into(),
                ],
            )?,
        )
    };
    Ok(parse_repository_files(&numstat, &status))
}

pub fn load_commit_tree_files(
    repository_path: &str,
    commit: &str,
) -> Result<Vec<String>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let hash = resolve_commit(&root, commit.trim())?;
    let output = git_output_owned(
        &root,
        &[
            "ls-tree".into(),
            "-r".into(),
            "--name-only".into(),
            "-z".into(),
            hash,
        ],
    )?;
    Ok(output
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}

pub fn load_commit_file_content(
    repository_path: &str,
    commit: &str,
    file_path: &str,
) -> Result<String, ApplicationError> {
    let path = Path::new(file_path);
    if file_path.is_empty()
        || path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(ApplicationError::new("file.commitPathInvalid"));
    }
    let root = repository_root(repository_path)?;
    let hash = resolve_commit(&root, commit.trim())?;
    git_output_owned(
        &root,
        &[
            "show".into(),
            format!("{hash}:{}", file_path.replace('\\', "/")),
        ],
    )
}

const MAX_IMAGE_PREVIEW_BYTES: usize = 20 * 1024 * 1024;

fn image_mime(file_path: &str) -> Option<&'static str> {
    let extension = Path::new(file_path)
        .extension()?
        .to_str()?
        .to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" | "jfif" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        "avif" => Some("image/avif"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0] as u32;
        let second = chunk.get(1).copied().unwrap_or(0) as u32;
        let third = chunk.get(2).copied().unwrap_or(0) as u32;
        let value = (first << 16) | (second << 8) | third;
        encoded.push(ALPHABET[((value >> 18) & 63) as usize] as char);
        encoded.push(ALPHABET[((value >> 12) & 63) as usize] as char);
        encoded.push(if chunk.len() > 1 {
            ALPHABET[((value >> 6) & 63) as usize] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            ALPHABET[(value & 63) as usize] as char
        } else {
            '='
        });
    }
    encoded
}

pub fn load_file_image(
    repository_path: &str,
    file_path: &str,
    source: &str,
    revision: Option<&str>,
) -> Result<Option<RepositoryImage>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_path = validated_file_path(file_path)?;
    if file_path.is_empty() {
        return Ok(None);
    }
    let git_path = file_path.replace('\\', "/");
    let mime = match image_mime(&git_path) {
        Some(mime) => mime,
        None => return Ok(None),
    };
    let bytes = match source {
        "worktree" => {
            let target = match repository_file_target(&root, &file_path) {
                Ok(target) => target,
                Err(_) => return Ok(None),
            };
            let canonical_root = match root.canonicalize() {
                Ok(path) => path,
                Err(_) => return Ok(None),
            };
            let resolved = match target.canonicalize() {
                Ok(path) => path,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(ApplicationError::new("file.imageRead").cause(error)),
            };
            if !resolved.starts_with(&canonical_root) {
                return Ok(None);
            }
            let metadata = match fs::metadata(&resolved) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(ApplicationError::new("file.imageRead").cause(error)),
            };
            if metadata.len() > MAX_IMAGE_PREVIEW_BYTES as u64 {
                return Err(ApplicationError::new("file.imageTooLarge"));
            }
            match fs::read(&resolved) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(ApplicationError::new("file.imageRead").cause(error)),
            }
        }
        "index" => {
            let reference = format!(":0:{git_path}");
            match command_output_bytes(&root, ["show", reference.as_str()]) {
                Ok(bytes) => bytes,
                Err(_) => return Ok(None),
            }
        }
        "commit" => {
            let revision = revision.map(str::trim).filter(|value| !value.is_empty());
            let Some(revision) = revision else {
                return Ok(None);
            };
            let hash = match resolve_commit(&root, revision) {
                Ok(hash) => hash,
                Err(_) => return Ok(None),
            };
            let reference = format!("{hash}:{git_path}");
            match command_output_bytes(&root, ["show", reference.as_str()]) {
                Ok(bytes) => bytes,
                Err(_) => return Ok(None),
            }
        }
        _ => return Err(ApplicationError::new("file.imageSourceInvalid")),
    };
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() > MAX_IMAGE_PREVIEW_BYTES {
        return Err(ApplicationError::new("file.imageTooLarge"));
    }
    Ok(Some(RepositoryImage {
        mime: mime.into(),
        data: base64_encode(&bytes),
        byte_length: bytes.len(),
    }))
}

pub fn commit_repository(
    repository_path: &str,
    message: &str,
    amend: bool,
    sign: bool,
) -> Result<(), ApplicationError> {
    if message.trim().is_empty() {
        return Err(ApplicationError::new("commit.messageRequired"));
    }
    let root = repository_root(repository_path)?;
    let mut args = vec!["commit".to_string()];
    if amend {
        args.push("--amend".into());
    }
    if sign {
        args.push("-S".into());
    }
    args.push("-m".into());
    args.push(message.to_string());
    git_output_owned(&root, &args).map(|_| ())
}

pub fn fetch_repository(repository_path: &str) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    git_output(&root, &["fetch", "--all", "--prune"]).map(|_| ())
}

fn unresolved_gitlink_paths(root: &Path) -> Result<HashSet<String>, ApplicationError> {
    let entries = git_output(root, &["ls-files", "-u"])?;
    Ok(entries
        .lines()
        .filter_map(|line| {
            let (metadata, path) = line.split_once('\t')?;
            metadata.starts_with("160000 ").then(|| path.to_string())
        })
        .collect())
}

pub fn resolve_gitlink_conflicts_local(repository_path: &str) -> Result<usize, ApplicationError> {
    let root = repository_root(repository_path)?;
    let paths = unresolved_gitlink_paths(&root)?;
    for path in &paths {
        git_output_owned(&root, &["add".into(), "--".into(), path.clone()])?;
    }
    Ok(paths.len())
}

fn repository_file_target(root: &Path, file_path: &str) -> Result<PathBuf, ApplicationError> {
    let file_path = validated_file_path(file_path)?;
    let target = root.join(&file_path);
    let canonical_root = std::fs::canonicalize(root)
        .map_err(|error| ApplicationError::new("repository.locate").cause(error))?;
    let mut parent = target.clone();
    while !parent.exists() {
        if !parent.pop() {
            return Err(ApplicationError::new("file.outsideRepositoryPath")
                .param("file_path", file_path.to_string()));
        }
    }
    let canonical_parent = std::fs::canonicalize(&parent)
        .map_err(|error| ApplicationError::new("file.locate").cause(error))?;
    if !canonical_parent.starts_with(&canonical_root) {
        return Err(ApplicationError::new("file.outsideRepositoryPath")
            .param("file_path", file_path.to_string()));
    }
    Ok(target)
}

fn conflict_stage_text(root: &Path, stage: usize, file_path: &str) -> (Option<String>, bool) {
    let reference = format!(":{stage}:{file_path}");
    match command_output_bytes(root, ["show", reference.as_str()]) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(value) if !value.contains('\0') => (Some(value), false),
            Ok(_) => (None, true),
            Err(_) => (None, true),
        },
        Err(_) => (None, false),
    }
}

fn has_conflict_markers(content: &str) -> bool {
    content.lines().any(|line| {
        line.starts_with("<<<<<<<") || line.starts_with("=======") || line.starts_with(">>>>>>>")
    })
}

fn write_conflict_result(
    root: &Path,
    file_path: &str,
    content: &str,
) -> Result<(), ApplicationError> {
    let target = repository_file_target(root, file_path)?;
    std::fs::write(&target, content.as_bytes())
        .map_err(|error| ApplicationError::new("conflict.write").cause(error))
}

pub fn resolve_conflict_block(
    repository_path: &str,
    file_path: &str,
    block_index: usize,
    strategy: &str,
) -> Result<String, ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_path = validated_file_path(file_path)?;
    if !unresolved_paths(&root)
        .iter()
        .any(|path| path == &file_path)
    {
        return Err(ApplicationError::new("conflict.notConflicted")
            .param("file_path", file_path.to_string()));
    }
    if !matches!(strategy, "current" | "incoming" | "both") {
        return Err(ApplicationError::new("conflict.blockStrategyInvalid"));
    }
    let target = repository_file_target(&root, &file_path)?;
    let content = std::fs::read_to_string(&target)
        .map_err(|error| ApplicationError::new("conflict.read").cause(error))?;
    let lines: Vec<&str> = content.lines().collect();
    let mut blocks = Vec::new();
    let mut cursor = 0;
    while cursor < lines.len() {
        if !lines[cursor].starts_with("<<<<<<<") {
            cursor += 1;
            continue;
        }
        let start = cursor;
        if cursor + 1 >= lines.len() {
            return Err(ApplicationError::new("conflict.markersIncomplete"));
        }
        let Some(separator_offset) = lines[cursor + 1..]
            .iter()
            .position(|line| line.starts_with("======="))
        else {
            return Err(ApplicationError::new("conflict.markersIncomplete"));
        };
        let separator = cursor + 1 + separator_offset;
        if separator + 1 >= lines.len() {
            return Err(ApplicationError::new("conflict.markersIncomplete"));
        }
        let Some(end_offset) = lines[separator + 1..]
            .iter()
            .position(|line| line.starts_with(">>>>>>>"))
        else {
            return Err(ApplicationError::new("conflict.markersIncomplete"));
        };
        let end = separator + 1 + end_offset;
        blocks.push((start, separator, end));
        cursor = end + 1;
    }
    let Some(&(start, separator, end)) = blocks.get(block_index) else {
        return Err(ApplicationError::new("conflict.blockMissing").param("index", block_index + 1));
    };
    let current = lines[start + 1..separator].join("\n");
    let incoming = lines[separator + 1..end].join("\n");
    let replacement = match strategy {
        "current" => current,
        "incoming" => incoming,
        _ if current.is_empty() => incoming,
        _ if incoming.is_empty() => current,
        _ => format!("{current}\n{incoming}"),
    };
    let mut next = Vec::with_capacity(lines.len());
    next.extend_from_slice(&lines[..start]);
    if !replacement.is_empty() {
        next.extend(replacement.split('\n'));
    }
    next.extend_from_slice(&lines[end + 1..]);
    let mut output = next.join("\n");
    if content.ends_with('\n') {
        output.push('\n');
    }
    write_conflict_result(&root, &file_path, &output)?;
    Ok(output)
}

pub fn load_conflict_file(
    repository_path: &str,
    file_path: &str,
) -> Result<ConflictFileContent, ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_path = validated_file_path(file_path)?;
    if !unresolved_paths(&root)
        .iter()
        .any(|path| path == &file_path)
    {
        return Err(ApplicationError::new("conflict.notConflicted")
            .param("file_path", file_path.to_string()));
    }
    let (base, base_binary) = conflict_stage_text(&root, 1, &file_path);
    let (current, current_binary) = conflict_stage_text(&root, 2, &file_path);
    let (incoming, incoming_binary) = conflict_stage_text(&root, 3, &file_path);
    let target = repository_file_target(&root, &file_path)?;
    let (result, result_binary) = match std::fs::read(&target) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(value) if !value.contains('\0') => (value, false),
            Ok(_) => (String::new(), true),
            Err(_) => (String::new(), true),
        },
        Err(_) => (String::new(), false),
    };
    let operation = repository_operation(&root);
    let rebase = operation.as_ref().is_some_and(|item| item.kind == "rebase");
    let gitlink = git_output_owned(
        &root,
        &[
            "ls-files".into(),
            "-u".into(),
            "--".into(),
            file_path.clone(),
        ],
    )
    .unwrap_or_default()
    .lines()
    .any(|line| line.starts_with("160000 "));
    Ok(ConflictFileContent {
        path: file_path,
        base,
        current,
        incoming,
        result,
        current_side: if rebase {
            "rebase-target".into()
        } else {
            "current-branch".into()
        },
        incoming_side: if rebase {
            "applied-commit".into()
        } else {
            "incoming-branch".into()
        },
        binary: gitlink || base_binary || current_binary || incoming_binary || result_binary,
        gitlink,
    })
}

pub fn resolve_conflict_file(
    repository_path: &str,
    file_path: &str,
    strategy: &str,
    content: Option<&str>,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_path = validated_file_path(file_path)?;
    if !unresolved_paths(&root)
        .iter()
        .any(|path| path == &file_path)
    {
        return Err(ApplicationError::new("conflict.notConflicted")
            .param("file_path", file_path.to_string()));
    }
    let target = repository_file_target(&root, &file_path)?;
    let gitlink = unresolved_gitlink_paths(&root)?.contains(&file_path);
    match strategy {
        "current" | "incoming" => {
            let side = if strategy == "current" {
                "ours"
            } else {
                "theirs"
            };
            git_output_owned(
                &root,
                &[
                    "checkout".into(),
                    format!("--{side}"),
                    "--".into(),
                    file_path.clone(),
                ],
            )?;
            if gitlink {
                git_output_owned(&root, &["add".into(), "--".into(), file_path.clone()])?;
            }
        }
        "both" => {
            let (current, _) = conflict_stage_text(&root, 2, &file_path);
            let (incoming, _) = conflict_stage_text(&root, 3, &file_path);
            let mut combined = current.unwrap_or_default();
            if let Some(incoming) = incoming.filter(|value| !value.is_empty()) {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&incoming);
            }
            std::fs::write(&target, combined.as_bytes())
                .map_err(|error| ApplicationError::new("conflict.write").cause(error))?;
        }
        "result" => {
            let content =
                content.ok_or_else(|| ApplicationError::new("conflict.resultRequired"))?;
            write_conflict_result(&root, &file_path, content)?;
        }
        "delete" => {
            git_output_owned(&root, &["rm".into(), "-f".into(), "--".into(), file_path])?;
        }
        _ => return Err(ApplicationError::new("conflict.strategyInvalid")),
    }
    Ok(())
}

pub fn launch_conflict_mergetool(
    repository_path: &str,
    file_path: &str,
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_path = validated_file_path(file_path)?;
    if !unresolved_paths(&root)
        .iter()
        .any(|path| path == &file_path)
    {
        return Err(ApplicationError::new("conflict.notConflicted")
            .param("file_path", file_path.to_string()));
    }
    if optional_git_output(&root, &["config", "--get", "merge.tool"])
        .trim()
        .is_empty()
    {
        return Err(ApplicationError::new("conflict.mergetoolRequired"));
    }
    git_output_owned(
        &root,
        &[
            "-c".into(),
            "mergetool.prompt=false".into(),
            "mergetool.trustExitCode=true".into(),
            "mergetool".into(),
            "--no-prompt".into(),
            "--".into(),
            file_path,
        ],
    )
    .map(|_| ())
}

pub fn preview_repository_rebase(
    repository_path: &str,
    onto: &str,
) -> Result<RebasePreview, ApplicationError> {
    let root = repository_root(repository_path)?;
    let onto_hash = resolve_commit(&root, onto.trim())?;
    let branch = git_output(&root, &["branch", "--show-current"])?
        .trim()
        .to_string();
    if branch.is_empty() {
        return Err(ApplicationError::new("rebase.detached"));
    }
    let head = resolve_commit(&root, "HEAD")?;
    let merge_base = git_output_owned(&root, &["merge-base".into(), head, onto_hash.clone()])?
        .trim()
        .to_string();
    let steps = operation_steps(&root, &format!("{onto_hash}..HEAD"), 0)
        .into_iter()
        .map(|mut step| {
            step.status = "pending".into();
            step
        })
        .collect();
    Ok(RebasePreview {
        branch,
        onto: onto_hash.clone(),
        onto_short_hash: onto_hash.chars().take(8).collect(),
        merge_base,
        steps,
    })
}

pub fn continue_repository_operation(repository_path: &str) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let operation =
        repository_operation(&root).ok_or_else(|| ApplicationError::new("operation.none"))?;
    if !operation.conflicts.is_empty() {
        return Err(
            ApplicationError::new("conflict.remaining").param("count", operation.conflicts.len())
        );
    }
    let args = match operation.kind.as_str() {
        "merge" => vec![
            "-c".into(),
            "core.editor=true".into(),
            "merge".into(),
            "--continue".into(),
        ],
        "rebase" => vec![
            "-c".into(),
            "core.editor=true".into(),
            "rebase".into(),
            "--continue".into(),
        ],
        "cherry-pick" => vec![
            "-c".into(),
            "core.editor=true".into(),
            "cherry-pick".into(),
            "--continue".into(),
        ],
        _ => return Err(ApplicationError::new("operation.continueUnsupported")),
    };
    match git_output_owned(&root, &args) {
        Ok(_) => Ok(()),
        Err(error)
            if operation.kind == "cherry-pick"
                && error
                    .diagnostic_text()
                    .to_ascii_lowercase()
                    .contains("cherry-pick is now empty") =>
        {
            git_output_owned(&root, &["cherry-pick".into(), "--skip".into()]).map(|_| ())
        }
        Err(error) => Err(error),
    }
}

pub fn skip_repository_operation(repository_path: &str) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let operation =
        repository_operation(&root).ok_or_else(|| ApplicationError::new("operation.none"))?;
    let command = match operation.kind.as_str() {
        "rebase" => "rebase",
        "cherry-pick" => "cherry-pick",
        _ => return Err(ApplicationError::new("merge.skipUnsupported")),
    };
    git_output_owned(&root, &[command.into(), "--skip".into()]).map(|_| ())
}

pub fn abort_repository_operation(repository_path: &str) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let operation =
        repository_operation(&root).ok_or_else(|| ApplicationError::new("operation.none"))?;
    let command = match operation.kind.as_str() {
        "merge" => "merge",
        "rebase" => "rebase",
        "cherry-pick" => "cherry-pick",
        _ => return Err(ApplicationError::new("conflict.abortUnsupported")),
    };
    git_output_owned(&root, &[command.into(), "--abort".into()]).map(|_| ())
}

fn parse_file_history_entries(output: &str) -> Vec<FileHistoryEntry> {
    output
        .split('\x1e')
        .filter_map(|record| {
            let metadata = record
                .split_once('\x1d')
                .map(|(metadata, _)| metadata)
                .unwrap_or(record);
            let fields: Vec<&str> = metadata.trim().split('\x1f').collect();
            (fields.len() >= 10).then(|| FileHistoryEntry {
                hash: fields[0].to_string(),
                short_hash: fields[0].chars().take(7).collect(),
                parents: fields[1]
                    .split_whitespace()
                    .map(ToString::to_string)
                    .collect(),
                author: fields[2].to_string(),
                email: fields[3].to_string(),
                time: fields[4].to_string(),
                committer: fields[5].to_string(),
                committer_email: fields[6].to_string(),
                commit_time: fields[7].to_string(),
                title: fields[8].to_string(),
                message: fields[9].trim().to_string(),
            })
        })
        .collect()
}

pub fn load_file_history(
    repository_path: &str,
    file_path: &str,
) -> Result<Vec<FileHistoryEntry>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_path = validated_file_path(file_path)?;
    let args = vec![
        "-c".into(),
        "core.quotepath=false".into(),
        "log".into(),
        "--all".into(),
        "--date-order".into(),
        "--follow".into(),
        "--max-count=200".into(),
        "--date=iso-strict".into(),
        "--pretty=format:%x1e%H%x1f%P%x1f%an%x1f%ae%x1f%aI%x1f%cn%x1f%ce%x1f%cI%x1f%s%x1f%B%x1d"
            .into(),
        "--".into(),
        file_path,
    ];
    Ok(parse_file_history_entries(&git_output_owned(&root, &args)?))
}

pub fn load_line_history(
    repository_path: &str,
    file_path: &str,
    line: usize,
    revision: Option<&str>,
) -> Result<Vec<FileHistoryEntry>, ApplicationError> {
    if line == 0 || line > 10_000_000 {
        return Err(ApplicationError::new("history.lineInvalid"));
    }
    let root = repository_root(repository_path)?;
    let file_path = validated_file_path(file_path)?;
    let revision = resolve_commit(&root, revision.unwrap_or("HEAD").trim())?;
    let line_range = format!("{line},{line}:{file_path}");
    let args = vec![
        "-c".into(),
        "core.quotepath=false".into(),
        "log".into(),
        "--max-count=200".into(),
        "--date=iso-strict".into(),
        "--no-color".into(),
        "--pretty=format:%x1e%H%x1f%P%x1f%an%x1f%ae%x1f%aI%x1f%cn%x1f%ce%x1f%cI%x1f%s%x1f%B%x1d"
            .into(),
        revision,
        "-L".into(),
        line_range,
    ];
    Ok(parse_file_history_entries(&git_output_owned(&root, &args)?))
}

pub fn load_file_commit_diff(
    repository_path: &str,
    commit: &str,
    file_path: &str,
    show_whitespace: bool,
) -> Result<Vec<DiffLine>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_path = validated_file_path(file_path)?;
    let commit = resolve_commit(&root, commit.trim())?;
    let parent_line = git_output_owned(
        &root,
        &[
            "rev-list".into(),
            "--parents".into(),
            "-n".into(),
            "1".into(),
            commit.clone(),
        ],
    )?;
    let parent = parent_line
        .split_whitespace()
        .nth(1)
        .map(ToString::to_string);
    let mut args = if let Some(parent) = parent {
        vec![
            "-c".into(),
            "core.quotepath=false".into(),
            "diff".into(),
            "--no-color".into(),
            parent,
            commit,
            "--unified=100000".into(),
        ]
    } else {
        vec![
            "-c".into(),
            "core.quotepath=false".into(),
            "show".into(),
            "--format=".into(),
            "--no-color".into(),
            commit,
            "--unified=100000".into(),
        ]
    };
    args.push("--".into());
    args.push(file_path);
    let diff = git_output_owned(&root, &args)?;
    Ok(parse_diff_text(&diff, show_whitespace))
}

pub fn load_file_blame(
    repository_path: &str,
    file_path: &str,
    revision: Option<&str>,
) -> Result<Vec<BlameLine>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let file_path = validated_file_path(file_path)?;
    let mut args = vec![
        "-c".into(),
        "core.quotepath=false".into(),
        "blame".into(),
        "--line-porcelain".into(),
    ];
    if let Some(revision) = revision.filter(|value| !value.trim().is_empty()) {
        args.push(resolve_commit(&root, revision.trim())?);
    }
    args.extend(["--".into(), file_path]);
    let output = git_output_owned(&root, &args)?;
    let mut result = Vec::new();
    let mut lines = output.lines();
    while let Some(header) = lines.next() {
        let fields: Vec<&str> = header.split_whitespace().collect();
        if fields.len() < 3 || fields[0].len() < 7 {
            continue;
        }
        let hash = fields[0].to_string();
        let original_line = fields[1].parse().unwrap_or(0);
        let line = fields[2].parse().unwrap_or(0);
        let mut author = String::new();
        let mut email = String::new();
        let mut time = String::new();
        let mut content = String::new();
        for metadata in lines.by_ref() {
            if let Some(value) = metadata.strip_prefix("author ") {
                author = value.to_string();
            } else if let Some(value) = metadata.strip_prefix("author-mail ") {
                email = value.trim_matches(&['<', '>'][..]).to_string();
            } else if let Some(value) = metadata.strip_prefix("author-time ") {
                time = value.to_string();
            } else if let Some(value) = metadata.strip_prefix('\t') {
                content = value.to_string();
                break;
            }
        }
        result.push(BlameLine {
            line,
            original_line,
            short_hash: hash.chars().take(7).collect(),
            hash,
            author,
            email,
            time,
            content,
        });
    }
    Ok(result)
}

pub fn preview_branch_prefix(
    repository_path: &str,
    prefix: &str,
) -> Result<Vec<String>, ApplicationError> {
    let root = repository_root(repository_path)?;
    let prefix = prefix.trim().trim_end_matches('/');
    if prefix.is_empty() {
        return Err(ApplicationError::new("branch.prefixRequired"));
    }
    let mut branches: Vec<String> = optional_git_output(
        &root,
        &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads"],
    )
    .lines()
    .map(str::trim)
    .filter(|branch| *branch == prefix || branch.starts_with(&format!("{prefix}/")))
    .map(ToString::to_string)
    .collect();
    branches.sort();
    Ok(branches)
}

pub fn delete_branch_prefix(
    repository_path: &str,
    prefix: &str,
    expected_branches: &[String],
) -> Result<(), ApplicationError> {
    let root = repository_root(repository_path)?;
    let mut actual = preview_branch_prefix(repository_path, prefix)?;
    let mut expected = expected_branches.to_vec();
    actual.sort();
    expected.sort();
    if actual.is_empty() {
        return Err(ApplicationError::new("branch.prefixEmpty"));
    }
    if actual != expected {
        return Err(ApplicationError::new("branch.selectionChanged"));
    }
    // Checked-out branches are skipped rather than rejected, so a group that happens to contain the
    // current branch still deletes everything else the confirmation dialog listed.
    let mut checked_out: HashSet<String> = parse_worktrees(&root)
        .into_iter()
        .filter_map(|worktree| worktree.branch)
        .collect();
    let current = optional_git_output(&root, &["branch", "--show-current"])
        .trim()
        .to_string();
    if !current.is_empty() {
        checked_out.insert(current);
    }
    actual.retain(|branch| !checked_out.contains(branch));
    // Every remaining branch was confirmed by the caller, and the checked-out ones are skipped, so an
    // empty list here just means the dialog already reported that nothing could be deleted.
    if actual.is_empty() {
        return Ok(());
    }
    let mut args = vec!["branch".into(), "-D".into(), "--".into()];
    args.extend(actual);
    git_output_owned(&root, &args).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    struct TestRepository(PathBuf);

    impl Drop for TestRepository {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn test_repository() -> TestRepository {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "branchline-git-test-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create test repository");
        git_output(&path, &["init"]).expect("git init");
        git_output(&path, &["config", "user.name", "Branchline Test"]).expect("git user name");
        git_output(&path, &["config", "user.email", "branchline@example.com"])
            .expect("git user email");
        fs::write(path.join("README.md"), "first\n").expect("write initial file");
        git_output(&path, &["add", "README.md"]).expect("git add");
        git_output(&path, &["commit", "-m", "初始提交"]).expect("git commit");
        TestRepository(path)
    }

    #[test]
    fn commit_graph_retains_deeper_history_for_older_branches() {
        assert!(COMMIT_GRAPH_LIMIT >= 2_000);
    }

    #[test]
    fn commit_graph_palette_has_twelve_distinct_lane_colors() {
        let unique: HashSet<_> = LANE_COLORS.iter().copied().collect();
        assert_eq!(LANE_COLORS.len(), 12);
        assert_eq!(unique.len(), LANE_COLORS.len());
    }

    #[test]
    fn normalizes_head_decorations_and_infers_only_an_exact_detached_branch() {
        assert_eq!(
            decorations("HEAD -> heads/feature/demo, refs/remotes/origin/feature/demo, tag: v1"),
            vec!["feature/demo", "origin/feature/demo", "v1"]
        );

        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read current branch")
            .trim()
            .to_string();
        git_output(&repository.0, &["checkout", "--detach"]).expect("detach at local branch head");

        assert_eq!(
            read_repository(&path)
                .expect("read detached repository")
                .branch,
            branch
        );
    }

    #[test]
    fn checks_out_tags_and_commits_with_detached_head() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let tagged_commit = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read initial commit")
            .trim()
            .to_string();
        create_repository_tag(&path, "release/first", &tagged_commit).expect("create tag");

        fs::write(repository.0.join("README.md"), "second\n").expect("write second commit");
        git_output(&repository.0, &["commit", "-am", "第二次提交"]).expect("create second commit");
        let second_commit = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read second commit")
            .trim()
            .to_string();

        checkout_repository_reference(&path, "refs/tags/release/first").expect("checkout tag");
        assert_eq!(
            git_output(&repository.0, &["rev-parse", "HEAD"])
                .expect("read checked out tag")
                .trim(),
            tagged_commit
        );
        assert!(git_output(&repository.0, &["branch", "--show-current"])
            .expect("read branch after tag checkout")
            .trim()
            .is_empty());

        checkout_repository_reference(&path, &second_commit).expect("checkout commit");
        assert_eq!(
            git_output(&repository.0, &["rev-parse", "HEAD"])
                .expect("read checked out commit")
                .trim(),
            second_commit
        );
        assert!(git_output(&repository.0, &["branch", "--show-current"])
            .expect("read branch after commit checkout")
            .trim()
            .is_empty());
    }

    #[test]
    fn keeps_local_branch_names_unqualified_when_a_case_variant_tag_exists() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let branch = "release_rdbms_oceanbase_guass";
        git_output(&repository.0, &["config", "core.ignoreCase", "true"])
            .expect("configure case-insensitive refs");
        git_output(&repository.0, &["branch", branch]).expect("create local branch");
        git_output(&repository.0, &["tag", "release_RDBMS_oceanbase_guass"])
            .expect("create case-variant tag");

        assert!(parse_local_branches(&repository.0)
            .iter()
            .any(|name| name == branch));
        assert!(parse_branches(&repository.0)
            .iter()
            .any(|name| name == branch));
        switch_repository_branch(&path, branch).expect("switch to local branch");
        assert_eq!(
            git_output(&repository.0, &["branch", "--show-current"])
                .expect("read current branch")
                .trim(),
            branch
        );
    }

    #[test]
    fn repository_state_token_changes_with_worktree_and_history() {
        let repository = test_repository();
        let clean = repository_state_token(&repository.0.to_string_lossy())
            .expect("read clean repository token");

        fs::write(repository.0.join("README.md"), "first\nsecond\n").expect("modify tracked file");
        let modified = repository_state_token(&repository.0.to_string_lossy())
            .expect("read modified repository token");
        assert_ne!(modified, clean);

        git_output(&repository.0, &["add", "README.md"]).expect("stage update");
        git_output(&repository.0, &["commit", "-m", "second commit"]).expect("commit update");
        let committed = repository_state_token(&repository.0.to_string_lossy())
            .expect("read committed repository token");
        assert_ne!(committed, modified);
    }

    #[test]
    fn ignores_leading_and_trailing_whitespace_changes_when_requested() {
        let repository = test_repository();
        fs::write(repository.0.join("README.md"), "  first   \nsec ond\n")
            .expect("change whitespace and add a substantive line");

        let rows = parse_unstaged_diff(&repository.0, "README.md", false)
            .expect("read whitespace-filtered diff");

        assert!(
            rows.iter()
                .all(|row| row.code.trim() != "first" || row.kind == "same"),
            "{:?}",
            rows.iter()
                .map(|row| (&row.kind, &row.code))
                .collect::<Vec<_>>()
        );
        assert!(rows
            .iter()
            .any(|row| row.code == "sec ond" && row.kind == "add"));
        assert!(parse_unstaged_diff(&repository.0, "README.md", true)
            .expect("read regular diff")
            .iter()
            .any(|row| row.code.trim() == "first" && row.kind != "same"));
    }

    #[test]
    fn ignores_blank_line_changes_when_whitespace_is_hidden() {
        let repository = test_repository();
        fs::write(repository.0.join("README.md"), "first\nsecond\n")
            .expect("write baseline with two lines");
        git_output(&repository.0, &["add", "README.md"]).expect("stage baseline");
        git_output(&repository.0, &["commit", "-m", "two-line baseline"]).expect("commit baseline");
        fs::write(repository.0.join("README.md"), "first\n\nsecond\n").expect("add a blank line");

        let rows = parse_unstaged_diff(&repository.0, "README.md", false)
            .expect("read whitespace-filtered diff");

        assert!(rows.is_empty());
        assert!(parse_unstaged_diff(&repository.0, "README.md", true)
            .expect("read regular diff")
            .iter()
            .any(|row| row.code.is_empty() && row.kind == "add"));
    }

    #[test]
    fn ignores_internal_whitespace_changes_when_whitespace_is_hidden() {
        let repository = test_repository();
        fs::write(
            repository.0.join("README.md"),
            "using System;\nusing Example;\n",
        )
        .expect("write baseline with compact spacing");
        git_output(&repository.0, &["add", "README.md"]).expect("stage baseline");
        git_output(&repository.0, &["commit", "-m", "spacing baseline"]).expect("commit baseline");
        fs::write(
            repository.0.join("README.md"),
            "using  System;\nusing Example;\n",
        )
        .expect("change internal whitespace");

        let hidden = parse_unstaged_diff(&repository.0, "README.md", false)
            .expect("read whitespace-filtered diff");
        let visible =
            parse_unstaged_diff(&repository.0, "README.md", true).expect("read regular diff");

        assert!(hidden.iter().all(|row| row.kind == "same"));
        assert!(visible.iter().any(|row| row.kind != "same"));
    }

    #[test]
    fn hides_large_format_only_rewrites_when_whitespace_is_hidden() {
        let repository = test_repository();
        let before = (0..240)
            .map(|index| format!("call_{index}(first, second);\n\n"))
            .collect::<String>();
        let after = (0..240)
            .map(|index| format!("call_{index} ( first , second ) ;\n"))
            .collect::<String>();
        fs::write(repository.0.join("README.md"), &before).expect("write formatted baseline");
        git_output(&repository.0, &["add", "README.md"]).expect("stage formatted baseline");
        git_output(&repository.0, &["commit", "-m", "format baseline"]).expect("commit baseline");
        fs::write(repository.0.join("README.md"), &after).expect("rewrite formatting");

        let rows = parse_unstaged_diff(&repository.0, "README.md", false)
            .expect("read whitespace-filtered diff");

        assert!(rows.is_empty());
    }

    #[test]
    fn non_whitespace_patch_uses_git_alignment_for_whitespace_only_file_changes() {
        let repository = test_repository();
        fs::write(
            repository.0.join("README.md"),
            "first\nusing System;\ncall(one,two)\nlast\n",
        )
        .expect("write baseline content");
        git_output(&repository.0, &["add", "README.md"]).expect("stage baseline");
        git_output(&repository.0, &["commit", "-m", "patch baseline"]).expect("commit baseline");
        fs::write(
            repository.0.join("README.md"),
            " first \n\nusing  System;\ncall( one, two )\n last\n",
        )
        .expect("change only whitespace and line alignment");

        let patch =
            load_unstaged_non_whitespace_patch(&repository.0.to_string_lossy(), "README.md")
                .expect("load non-whitespace patch");

        assert!(patch.is_empty(), "unexpected patch:\n{patch}");
    }

    #[test]
    fn non_whitespace_patch_stages_code_change_without_adjacent_whitespace_changes() {
        let repository = test_repository();
        fs::write(
            repository.0.join("README.md"),
            "first\nusing System;\ncall(one,two)\nlast\n",
        )
        .expect("write baseline content");
        git_output(&repository.0, &["add", "README.md"]).expect("stage baseline");
        git_output(&repository.0, &["commit", "-m", "patch baseline"]).expect("commit baseline");
        fs::write(
            repository.0.join("README.md"),
            " first \n\nusing  System;\ncall( one, two! )\n last\n",
        )
        .expect("change code and whitespace");

        let path = repository.0.to_string_lossy().to_string();
        let patch = load_unstaged_non_whitespace_patch(&path, "README.md")
            .expect("load non-whitespace patch");
        assert!(!patch.lines().any(|line| line == "+" || line == "-"));
        stage_non_whitespace_patch(&path, &patch).expect("stage non-whitespace patch");

        assert_eq!(
            git_output(&repository.0, &["show", ":README.md"]).expect("read index file"),
            "first\nusing System;\ncall( one, two! )\nlast\n"
        );
        assert_eq!(
            fs::read_to_string(repository.0.join("README.md")).expect("read worktree file"),
            " first \n\nusing  System;\ncall( one, two! )\n last\n"
        );
    }

    #[test]
    fn preserves_both_whitespace_variants_for_line_patch_context() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        fs::write(repository.0.join("README.md"), "first\nsecond\nthird\n")
            .expect("write patch context baseline");
        git_output(&repository.0, &["add", "README.md"]).expect("stage patch context baseline");
        git_output(&repository.0, &["commit", "-m", "patch context baseline"])
            .expect("commit patch context baseline");
        fs::write(
            repository.0.join("README.md"),
            "  first  \nsecond!\nthird\n",
        )
        .expect("modify whitespace and substantive content");

        let rows = parse_unstaged_diff(&repository.0, "README.md", false)
            .expect("read whitespace-filtered diff");
        let hidden_whitespace_row = rows
            .iter()
            .find(|row| row.kind == "same" && row.old_code.is_some() && row.new_code.is_some())
            .expect("retain old and new forms for the hidden whitespace change");
        assert_eq!(hidden_whitespace_row.old_code.as_deref(), Some("first"));
        assert_eq!(hidden_whitespace_row.new_code.as_deref(), Some("  first  "));

        let stage_patch_text = "diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1,3 +1,3 @@\n first\n-second\n+second!\n third\n";
        stage_patch(&path, stage_patch_text).expect("stage substantive line with old-side context");
        let restore_patch_text = "diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1,3 +1,3 @@\n   first  \n-second\n+second!\n third\n";
        restore_patch(&path, restore_patch_text)
            .expect("restore substantive line with new-side context");

        assert_eq!(
            fs::read_to_string(repository.0.join("README.md")).expect("read restored file"),
            "  first  \nsecond\nthird\n"
        );
        assert!(
            git_output(&repository.0, &["diff", "--cached", "--", "README.md"])
                .expect("read staged diff")
                .contains("+second!")
        );
    }

    #[test]
    fn restores_an_insertion_only_worktree_patch() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        fs::write(repository.0.join("README.md"), "first\ninserted\n")
            .expect("modify tracked file");
        let patch = "diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1,0 +2,1 @@\n+inserted\n";

        restore_patch(&path, patch).expect("restore insertion-only patch");

        assert_eq!(
            fs::read_to_string(repository.0.join("README.md")).expect("read restored file"),
            "first\n"
        );
    }

    #[test]
    fn unstages_a_selected_patch_without_changing_the_worktree() {
        let repository = test_repository();
        git_output(&repository.0, &["config", "core.autocrlf", "false"]).unwrap();
        let path = repository.0.to_string_lossy().to_string();
        fs::write(repository.0.join("README.md"), "first!\nsecond\n").unwrap();
        git_output(&repository.0, &["add", "README.md"]).unwrap();
        fs::write(repository.0.join("README.md"), "first!\nsecond\nlocal\n").unwrap();
        let patch = "diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1,1 +1,2 @@\n first!\n+second\n";
        unstage_patch(&path, patch).expect("unstage selected insertion");
        assert_eq!(
            git_output(&repository.0, &["show", ":README.md"]).unwrap(),
            "first!\n"
        );
        assert_eq!(
            fs::read_to_string(repository.0.join("README.md")).unwrap(),
            "first!\nsecond\nlocal\n"
        );
        assert!(unstage_patch(&path, "").is_err());
        assert!(unstage_patch(&path, "--- a/../outside\n+++ b/../outside\n").is_err());
    }

    #[test]
    fn unstages_a_new_file_patch_without_head() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        git_output(&repository.0, &["checkout", "--orphan", "empty"]).unwrap();
        git_output(&repository.0, &["rm", "--cached", "README.md"]).unwrap();
        fs::write(repository.0.join("new.txt"), "new\n").unwrap();
        git_output(&repository.0, &["add", "new.txt"]).unwrap();
        let patch = "diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,1 @@\n+new\n";
        unstage_patch(&path, patch).expect("unstage added file without HEAD");
        assert!(git_output(&repository.0, &["ls-files", "--", "new.txt"])
            .unwrap()
            .is_empty());
        assert_eq!(
            fs::read_to_string(repository.0.join("new.txt")).unwrap(),
            "new\n"
        );
    }

    #[test]
    fn unstaging_a_deleted_executable_preserves_its_head_mode() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        git_output(&repository.0, &["update-index", "--chmod=+x", "README.md"]).unwrap();
        git_output(&repository.0, &["commit", "-m", "make executable"]).unwrap();
        git_output(&repository.0, &["rm", "-f", "README.md"]).unwrap();
        let patch = "diff --git a/README.md b/README.md\ndeleted file mode 100644\n--- a/README.md\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-first\n";
        unstage_patch(&path, patch).expect("restore deleted executable to index");
        let index_entry =
            git_output(&repository.0, &["ls-files", "--stage", "--", "README.md"]).unwrap();
        assert!(index_entry.starts_with("100755 "), "{index_entry}");
        assert!(!repository.0.join("README.md").exists());
    }

    #[test]
    fn crlf_diff_rows_keep_patch_content_separate_from_display_text() {
        let rows = parse_diff_text(
            "@@ -1,3 +1,3 @@\n context\r\n-old\r\n+new\r\n tail\r\n",
            true,
        );
        assert_eq!(rows[0].old_code.as_deref(), Some("context\r"));
        assert_eq!(rows[1].old_code.as_deref(), Some("old\r"));
        assert_eq!(rows[2].new_code.as_deref(), Some("new\r"));
        assert_eq!(rows[2].code, "new");
        let hidden = parse_diff_text(
            "@@ -1,2 +1,2 @@\n-old\r\n-tail\r\n+new\r\n+  tail  \r\n",
            false,
        );
        assert_eq!(hidden[2].old_code.as_deref(), Some("tail\r"));
        assert_eq!(hidden[2].new_code.as_deref(), Some("  tail  \r"));
    }

    #[test]
    fn parsed_crlf_block_can_be_staged_unstaged_and_restored() {
        let repository = test_repository();
        let root = &repository.0;
        let path = root.to_string_lossy().to_string();
        git_output(root, &["config", "core.autocrlf", "false"]).unwrap();
        let before = "context\r\nold\r\ntail\r\n";
        let after = "context\r\nnew\r\ntail\r\n";
        fs::write(root.join("README.md"), before).unwrap();
        git_output(root, &["add", "README.md"]).unwrap();
        git_output(root, &["commit", "-m", "CRLF baseline"]).unwrap();
        // Reproduce repositories whose existing index retains CRLF even with input conversion.
        git_output(root, &["config", "core.autocrlf", "input"]).unwrap();
        fs::write(root.join("README.md"), after).unwrap();
        let rows = parse_unstaged_diff(root, "README.md", true).unwrap();
        let body: String = rows
            .iter()
            .map(|row| {
                let (prefix, code) = match row.kind.as_str() {
                    "del" => ('-', row.old_code.as_ref().unwrap()),
                    "add" => ('+', row.new_code.as_ref().unwrap()),
                    _ => (' ', row.old_code.as_ref().unwrap()),
                };
                format!("{prefix}{code}\n")
            })
            .collect();
        let patch = format!("diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1,3 +1,3 @@\n{body}");
        stage_patch(&path, &patch).expect("stage parsed CRLF block");
        assert_eq!(git_output(root, &["show", ":README.md"]).unwrap(), after);
        unstage_patch(&path, &patch).expect("unstage CRLF block");
        assert_eq!(git_output(root, &["show", ":README.md"]).unwrap(), before);
        assert_eq!(fs::read_to_string(root.join("README.md")).unwrap(), after);
        restore_patch(&path, &patch).expect("restore CRLF block");
        assert_eq!(fs::read_to_string(root.join("README.md")).unwrap(), before);
    }

    #[test]
    fn retains_missing_newline_markers_in_diff_rows() {
        let rows = parse_diff_text(
            "@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n\\ No newline at end of file\n",
            true,
        );
        assert!(rows[0].old_no_newline);
        assert!(rows[1].new_no_newline);
    }

    #[test]
    fn hidden_whitespace_context_keeps_replacements_in_file_order() {
        let rows = parse_diff_text("@@ -1,2 +1,2 @@\n-old\n-tail\n+new\n+  tail  \n", false);
        assert_eq!(
            rows.iter()
                .map(|row| (row.kind.as_str(), row.code.as_str()))
                .collect::<Vec<_>>(),
            vec![("del", "old"), ("add", "new"), ("same", "  tail  ")]
        );
    }

    #[test]
    fn undoes_last_commit_while_preserving_changes_as_unstaged() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        fs::write(repository.0.join("README.md"), "second\n").expect("write second commit");
        git_output(&repository.0, &["add", "README.md"]).expect("stage second commit");
        let parent = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read parent commit")
            .trim()
            .to_string();
        git_output(&repository.0, &["commit", "-m", "第二次提交"]).expect("create second commit");

        let message = undo_last_commit(&path).expect("undo latest commit");

        assert_eq!(message.trim(), "第二次提交");
        assert_eq!(
            git_output(&repository.0, &["rev-parse", "HEAD"])
                .expect("read restored head")
                .trim(),
            parent
        );
        assert_eq!(
            fs::read_to_string(repository.0.join("README.md")).expect("read preserved changes"),
            "second\n"
        );
        assert!(git_output(&repository.0, &["status", "--porcelain"])
            .expect("read undo status")
            .lines()
            .any(|line| line.starts_with(" M README.md")));
    }

    #[test]
    fn undoes_last_commit_without_rejecting_existing_worktree_changes() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        fs::write(repository.0.join("README.md"), "second\n").expect("write second commit");
        git_output(&repository.0, &["add", "README.md"]).expect("stage second commit");
        git_output(&repository.0, &["commit", "-m", "第二次提交"]).expect("create second commit");
        fs::write(repository.0.join("README.md"), "second\nlocal\n")
            .expect("write existing worktree change");

        let message = undo_last_commit(&path).expect("undo latest commit with dirty worktree");

        assert_eq!(message.trim(), "第二次提交");
        assert_eq!(
            fs::read_to_string(repository.0.join("README.md")).expect("read preserved changes"),
            "second\nlocal\n"
        );
        assert!(git_output(&repository.0, &["status", "--porcelain"])
            .expect("read undo status")
            .lines()
            .any(|line| line.starts_with(" M README.md")));
    }

    #[test]
    fn reverts_a_regular_commit_into_a_new_commit() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        fs::write(repository.0.join("README.md"), "second\n").expect("write second commit");
        git_output(&repository.0, &["add", "README.md"]).expect("stage second commit");
        git_output(&repository.0, &["commit", "-m", "第二次提交"]).expect("create second commit");
        let reverted = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read reverted source")
            .trim()
            .to_string();

        revert_repository_commit(&path, &reverted, None).expect("revert latest commit");

        assert_eq!(
            fs::read_to_string(repository.0.join("README.md")).expect("read reverted file"),
            "first\n"
        );
        assert_eq!(
            git_output(&repository.0, &["log", "-1", "--format=%s"])
                .expect("read revert subject")
                .trim(),
            "Revert \"第二次提交\""
        );
    }

    #[test]
    fn saves_and_clears_a_repository_commit_template() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();

        let snapshot = update_repository_commit_template(
            &path,
            "feat: complete message\n\nIssue: BL-42\n# editor hint\n",
        )
        .expect("save repository template");
        let template = snapshot.commit_template.expect("read saved template");
        assert_eq!(
            template.content,
            "feat: complete message\n\nIssue: BL-42\n# editor hint\n"
        );
        assert_eq!(
            git_output(
                &repository.0,
                &["config", "--local", "--get", "commit.template"]
            )
            .expect("read local template setting")
            .trim(),
            template.path
        );

        let snapshot = clear_repository_commit_template(&path).expect("clear repository template");
        assert!(git_output(
            &repository.0,
            &["config", "--local", "--get", "commit.template"]
        )
        .is_err());
        assert!(
            snapshot.commit_template.is_none()
                || snapshot.commit_template.unwrap().path != template.path
        );
        assert!(!Path::new(&template.path).exists());
    }

    #[test]
    fn reads_repository_and_updates_staging_state() {
        let repository = test_repository();
        fs::write(
            repository.0.join(".git").join("commit-template.txt"),
            "feat: 默认标题\n\n默认正文\n# 提交时删除此注释\n",
        )
        .expect("write commit template");
        git_output(
            &repository.0,
            &["config", "commit.template", ".git/commit-template.txt"],
        )
        .expect("configure commit template");
        fs::write(repository.0.join("README.md"), "first\nsecond\n").expect("update file");
        let path = repository.0.to_string_lossy().to_string();

        let snapshot = read_repository(&path).expect("read repository");
        assert_eq!(snapshot.commits.len(), 1);
        assert_eq!(snapshot.commits[0].title, "初始提交");
        assert_eq!(snapshot.files.len(), 1);
        assert!(snapshot.files[0].unstaged);
        let template = snapshot.commit_template.expect("read commit template");
        assert_eq!(
            Path::new(&template.path)
                .file_name()
                .and_then(|value| value.to_str()),
            Some("commit-template.txt")
        );
        assert!(template.content.contains("feat: 默认标题"));

        let staged_files = stage_files(&path, &["README.md".into()], false).expect("stage file");
        assert!(staged_files[0].staged);
        let snapshot = read_repository(&path).expect("read staged repository");
        assert!(snapshot.files[0].staged);

        fs::write(repository.0.join("README.md"), "first\nsecond\nthird\n")
            .expect("add unstaged update after staging");
        let discarded_files = discard_worktree_files(&path, &["README.md".into()])
            .expect("discard unstaged tracked update");
        assert_eq!(
            fs::read_to_string(repository.0.join("README.md"))
                .expect("read restored file")
                .replace("\r\n", "\n"),
            "first\nsecond\n"
        );
        assert!(discarded_files[0].staged);
        assert!(!discarded_files[0].unstaged);

        fs::write(repository.0.join("untracked.txt"), "temporary\n").expect("write untracked file");
        discard_worktree_files(&path, &["untracked.txt".into()]).expect("discard untracked file");
        assert!(!repository.0.join("untracked.txt").exists());
        assert!(discard_worktree_files(&path, &["../outside.txt".into()]).is_err());

        let unstaged_files = unstage_files(&path, &["README.md".into()]).expect("unstage file");
        assert!(unstaged_files[0].unstaged);
        let snapshot = read_repository(&path).expect("read unstaged repository");
        assert!(snapshot.files[0].unstaged);

        git_output(&repository.0, &["add", "README.md"]).expect("stage history update");
        git_output(
            &repository.0,
            &["commit", "-m", "更新说明", "-m", "完整提交正文"],
        )
        .expect("commit history update");
        let history = load_file_history(&path, "README.md").expect("load file history");
        assert_eq!(history.len(), 2);
        assert!(history[0].message.contains("完整提交正文"));
        let stats = load_commit_stats(&path, &history[0].hash).expect("load commit stats");
        assert_eq!(stats.files, 1);
        assert_eq!(stats.additions, 1);
        let commit_files = load_commit_files(&path, &history[0].hash).expect("load commit files");
        assert_eq!(commit_files.len(), 1);
        assert_eq!(commit_files[0].path, "README.md");
        assert_eq!(commit_files[0].r#type, "M");
        let root_files = load_commit_files(&path, &history[1].hash).expect("load root files");
        assert_eq!(root_files.len(), 1);
        assert_eq!(root_files[0].r#type, "A");
        assert!(
            !load_file_commit_diff(&path, &history[0].hash, "README.md", true)
                .expect("load historical file diff")
                .is_empty()
        );
        let blame = load_file_blame(&path, "README.md", None).expect("load file blame");
        assert_eq!(blame.len(), 2);
        let historical_blame = load_file_blame(&path, "README.md", Some(&history[1].hash))
            .expect("load blame at historical revision");
        assert_eq!(historical_blame.len(), 1);
        let line_history =
            load_line_history(&path, "README.md", 2, None).expect("load selected line history");
        assert_eq!(line_history.len(), 1);
        assert_eq!(line_history[0].title, "更新说明");

        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read base branch")
            .trim()
            .to_string();
        git_output(&repository.0, &["switch", "-c", "history/unmerged"])
            .expect("create unmerged history branch");
        fs::write(
            repository.0.join("README.md"),
            "first\nsecond\nbranch only\n",
        )
        .expect("write unmerged file update");
        git_output(&repository.0, &["add", "README.md"]).expect("stage unmerged file update");
        git_output(&repository.0, &["commit", "-m", "未合入文件修改"])
            .expect("commit unmerged file update");
        git_output(&repository.0, &["switch", &base_branch]).expect("return to base branch");
        let all_ref_history =
            load_file_history(&path, "README.md").expect("load history across refs");
        assert!(all_ref_history
            .iter()
            .any(|entry| entry.title == "未合入文件修改"));

        git_output(&repository.0, &["branch", "feat/one"]).expect("create first branch");
        git_output(&repository.0, &["branch", "feat/two"]).expect("create second branch");
        let branches = preview_branch_prefix(&path, "feat").expect("preview prefix");
        assert_eq!(branches, vec!["feat/one", "feat/two"]);
        delete_branch_prefix(&path, "feat", &branches).expect("delete prefix");
        assert!(preview_branch_prefix(&path, "feat")
            .expect("preview deleted prefix")
            .is_empty());
    }

    #[test]
    fn pushes_a_named_local_branch_to_its_upstream_without_switching_branches() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let remote = TestRepository(repository.0.with_extension("publish.git"));
        fs::create_dir_all(&remote.0).expect("create publish remote directory");
        git_output(&remote.0, &["init", "--bare"]).expect("init publish remote");
        let remote_path = remote.0.to_string_lossy().to_string();
        git_output(&repository.0, &["remote", "add", "publish", &remote_path])
            .expect("add publish remote");
        let original_branch =
            git_output(&repository.0, &["branch", "--show-current"]).expect("read original branch");
        git_output(&repository.0, &["checkout", "-b", "feature/local-push"])
            .expect("create local branch");
        git_output(
            &repository.0,
            &["push", "publish", "HEAD:refs/heads/review/remote-name"],
        )
        .expect("seed upstream branch");
        git_output(
            &repository.0,
            &[
                "branch",
                "--set-upstream-to=publish/review/remote-name",
                "feature/local-push",
            ],
        )
        .expect("configure upstream");
        fs::write(repository.0.join("README.md"), "local branch update\n")
            .expect("write local branch update");
        git_output(&repository.0, &["add", "README.md"]).expect("stage local branch update");
        git_output(&repository.0, &["commit", "-m", "local branch update"])
            .expect("commit local branch update");
        git_output(&repository.0, &["checkout", original_branch.trim()])
            .expect("return to original branch");

        push_repository_branch(&path, "feature/local-push").expect("push named branch");

        let local_head = git_output(&repository.0, &["rev-parse", "feature/local-push"])
            .expect("read local head");
        let remote_head = git_output(&remote.0, &["rev-parse", "refs/heads/review/remote-name"])
            .expect("read upstream head");
        assert_eq!(local_head.trim(), remote_head.trim());
        assert_eq!(
            git_output(&repository.0, &["branch", "--show-current"])
                .expect("read current branch")
                .trim(),
            original_branch.trim()
        );
    }

    #[test]
    fn publishes_a_branch_without_upstream_to_origin() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let remote = TestRepository(repository.0.with_extension("origin.git"));
        fs::create_dir_all(&remote.0).expect("create origin directory");
        git_output(&remote.0, &["init", "--bare"]).expect("init origin");
        let remote_path = remote.0.to_string_lossy().to_string();
        git_output(&repository.0, &["remote", "add", "origin", &remote_path]).expect("add origin");
        git_output(&repository.0, &["branch", "feature/publish"]).expect("create local branch");

        push_repository_branch(&path, "feature/publish").expect("publish named branch");

        let upstream = git_output(
            &repository.0,
            &[
                "rev-parse",
                "--symbolic-full-name",
                "feature/publish@{upstream}",
            ],
        )
        .expect("read configured upstream");
        assert_eq!(upstream.trim(), "refs/remotes/origin/feature/publish");
        assert_eq!(
            push_repository_branch(&path, "origin/feature/publish")
                .unwrap_err()
                .code,
            "branch.localMissing"
        );
    }

    #[test]
    fn pushes_a_named_tag_to_origin_without_pushing_other_tags() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let remote = TestRepository(repository.0.with_extension("tags.git"));
        fs::create_dir_all(&remote.0).expect("create tag remote directory");
        git_output(&remote.0, &["init", "--bare"]).expect("init tag remote");
        let remote_path = remote.0.to_string_lossy().to_string();
        git_output(&repository.0, &["remote", "add", "origin", &remote_path]).expect("add origin");
        git_output(&repository.0, &["tag", "v1.0"]).expect("create tag to push");
        git_output(&repository.0, &["tag", "v2.0"]).expect("create unrelated local tag");

        push_repository_tag(&path, "v1.0").expect("push named tag");

        assert!(git_success(
            &remote.0,
            &["show-ref", "--verify", "--quiet", "refs/tags/v1.0"]
        ));
        assert!(!git_success(
            &remote.0,
            &["show-ref", "--verify", "--quiet", "refs/tags/v2.0"]
        ));
    }

    #[test]
    fn pushes_all_local_tags_to_origin() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let remote = TestRepository(repository.0.with_extension("all-tags.git"));
        fs::create_dir_all(&remote.0).expect("create tag remote directory");
        git_output(&remote.0, &["init", "--bare"]).expect("init tag remote");
        let remote_path = remote.0.to_string_lossy().to_string();
        git_output(&repository.0, &["remote", "add", "origin", &remote_path]).expect("add origin");
        git_output(&repository.0, &["tag", "v1.0"]).expect("create first tag");
        git_output(&repository.0, &["tag", "v2.0"]).expect("create second tag");

        push_repository_tags(&path).expect("push every local tag");

        for tag in ["v1.0", "v2.0"] {
            assert!(git_success(
                &remote.0,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/tags/{tag}")
                ]
            ));
        }
    }

    #[test]
    fn stages_and_unstages_a_large_batch_of_literal_paths() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let mut paths = vec!["[draft] notes.txt".to_string()];
        paths
            .extend((0..390).map(|index| format!("{index:03}-{}.txt", "long filename ".repeat(6))));
        assert!(paths.iter().map(|path| path.len() + 3).sum::<usize>() > 32_767);
        for file in paths.iter().map(String::as_str).chain(["d notes.txt"]) {
            fs::write(repository.0.join(file), "content\n").expect("write worktree file");
        }

        let staged = stage_files(&path, &paths, false).expect("stage batch");
        assert_eq!(
            staged.iter().filter(|file| file.staged).count(),
            paths.len()
        );
        assert!(staged
            .iter()
            .any(|file| file.path == "[draft] notes.txt" && file.staged));
        assert!(staged
            .iter()
            .any(|file| file.path == "d notes.txt" && !file.staged));

        let unstaged = unstage_files(&path, &paths).expect("unstage batch");
        assert_eq!(unstaged.len(), paths.len() + 1);
        assert!(unstaged.iter().all(|file| !file.staged && file.unstaged));
    }

    #[test]
    fn untracked_file_stats_count_content_before_and_after_staging() {
        let repository = test_repository();
        let fixtures: &[(&str, &[u8], usize)] = &[
            ("新增 文件.txt", "第一行\n第二行\n".as_bytes(), 2),
            ("empty.txt", b"", 0),
            ("no-final-newline.txt", b"first\nsecond", 2),
            ("crlf.txt", b"first\r\nsecond\r\n", 2),
            ("blank-lines.txt", b"\n\n", 2),
            ("legacy-encoding.txt", b"\xff\xfe\ntext", 2),
            ("binary.dat", b"first\n\0second\n", 0),
        ];
        for (name, content, _) in fixtures {
            fs::write(repository.0.join(name), content).expect("write untracked fixture");
        }

        let files = parse_changed_files(&repository.0);
        for (name, _, expected) in fixtures {
            let file = files.iter().find(|file| file.path == *name).expect(name);
            assert_eq!((file.add, file.del), (*expected, 0), "{name}");
            assert_eq!(
                (file.unstaged_add, file.unstaged_del),
                (*expected, 0),
                "{name}"
            );
            assert_eq!((file.staged_add, file.staged_del), (0, 0), "{name}");
            assert!(!file.staged && file.unstaged, "{name}");
            assert_eq!(file.r#type, "A", "{name}");
        }

        git_output(&repository.0, &["add", "--all"]).expect("stage new files");
        let files = parse_changed_files(&repository.0);
        for (name, _, expected) in fixtures {
            let file = files.iter().find(|file| file.path == *name).expect(name);
            assert_eq!((file.add, file.del), (*expected, 0), "{name}");
            assert_eq!((file.staged_add, file.staged_del), (*expected, 0), "{name}");
            assert_eq!((file.unstaged_add, file.unstaged_del), (0, 0), "{name}");
            assert!(file.staged && !file.unstaged, "{name}");
        }
    }

    #[test]
    fn repository_file_stats_are_separated_by_staged_and_unstaged_diff() {
        let repository = test_repository();
        fs::write(repository.0.join("README.md"), "staged\n").expect("write staged version");
        git_output(&repository.0, &["add", "README.md"]).expect("stage file change");
        fs::write(repository.0.join("README.md"), "staged\nunstaged\n")
            .expect("write unstaged version");

        let snapshot = read_repository(&repository.0.to_string_lossy()).expect("read repository");
        let file = snapshot
            .files
            .iter()
            .find(|file| file.path == "README.md")
            .expect("changed file");

        assert_eq!((file.staged_add, file.staged_del), (1, 1));
        assert_eq!((file.unstaged_add, file.unstaged_del), (1, 0));
    }

    #[test]
    fn separates_staged_and_unstaged_diff_for_the_same_file() {
        let repository = test_repository();
        fs::write(repository.0.join("README.md"), "first\nstaged\n").expect("write staged change");
        git_output(&repository.0, &["add", "README.md"]).expect("stage change");
        fs::write(repository.0.join("README.md"), "first\nstaged\nunstaged\n")
            .expect("write unstaged change");

        let staged = parse_staged_diff(&repository.0, "README.md", true).expect("read staged diff");
        let unstaged =
            parse_unstaged_diff(&repository.0, "README.md", true).expect("read unstaged diff");

        assert!(staged
            .iter()
            .any(|line| line.code == "staged" && line.kind == "add"));
        assert!(!staged
            .iter()
            .any(|line| line.code == "unstaged" && line.kind == "add"));
        assert!(unstaged
            .iter()
            .any(|line| line.code == "unstaged" && line.kind == "add"));
        assert!(!unstaged
            .iter()
            .any(|line| line.code == "staged" && line.kind == "add"));
    }

    #[test]
    fn stages_a_context_anchored_deletion_patch_at_the_original_location() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        fs::write(repository.0.join("README.md"), "top\nremove\nbottom\n").expect("write baseline");
        git_output(&repository.0, &["add", "README.md"]).expect("stage baseline");
        git_output(&repository.0, &["commit", "-m", "baseline"]).expect("commit baseline");
        fs::write(repository.0.join("README.md"), "top\nbottom\n").expect("remove line");
        let patch = "diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1,3 +1,2 @@\n top\n-remove\n bottom\n";

        stage_patch(&path, patch).expect("stage deletion patch");

        let cached = git_output(&repository.0, &["diff", "--cached", "--", "README.md"])
            .expect("read cached diff");
        assert!(cached.contains("-remove"));
        assert!(!cached.contains("+remove"));
    }

    #[test]
    fn deletes_available_prefix_branches_and_skips_worktree_branches() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let worktree_path = repository.0.with_file_name(format!(
            "{}-linked",
            repository
                .0
                .file_name()
                .and_then(|name| name.to_str())
                .expect("repository name")
        ));
        git_output(&repository.0, &["branch", "feature/free"]).expect("create free branch");
        git_output(&repository.0, &["branch", "feature/linked"]).expect("create linked branch");
        git_output(
            &repository.0,
            &[
                "worktree",
                "add",
                worktree_path.to_str().expect("worktree path"),
                "feature/linked",
            ],
        )
        .expect("add linked worktree");

        let branches = preview_branch_prefix(&path, "feature").expect("preview prefix");
        delete_branch_prefix(&path, "feature", &branches)
            .expect("checked out worktree branch is skipped");
        assert_eq!(
            preview_branch_prefix(&path, "feature").expect("preview remaining prefix"),
            vec!["feature/linked"]
        );
        let _ = fs::remove_dir_all(worktree_path);
    }

    #[test]
    fn skips_the_current_branch_instead_of_rejecting_the_prefix() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        git_output(&repository.0, &["branch", "feature/other"]).expect("create other branch");
        git_output(&repository.0, &["checkout", "-b", "feature/current"])
            .expect("checkout current branch");

        let branches = preview_branch_prefix(&path, "feature").expect("preview prefix");
        delete_branch_prefix(&path, "feature", &branches).expect("current branch is skipped");
        assert_eq!(
            preview_branch_prefix(&path, "feature").expect("preview remaining prefix"),
            vec!["feature/current"]
        );
    }

    #[test]
    fn reports_the_immediate_superproject_for_a_submodule() {
        let repository = test_repository();
        let submodule_source = test_repository();
        let source_path = submodule_source.0.to_string_lossy().to_string();
        git_output(
            &repository.0,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                &source_path,
                "vendor/module",
            ],
        )
        .expect("add test submodule");

        let submodule_path = repository.0.join("vendor/module");
        let snapshot = read_repository(&submodule_path.to_string_lossy()).expect("read submodule");
        let expected_parent = display_path(&repository.0.canonicalize().expect("canonical parent"))
            .replace('\\', "/");
        let actual_parent = snapshot
            .superproject_path
            .expect("submodule should expose its superproject");
        assert!(
            !actual_parent.contains(r"\\?\"),
            "superproject path should be displayable: {actual_parent}"
        );

        assert_eq!(actual_parent.replace('\\', "/"), expected_parent);
    }

    #[test]
    fn strips_the_windows_extended_length_prefix() {
        assert_eq!(
            display_path(Path::new(r"\\?\E:\code\Branchline")),
            r"E:\code\Branchline"
        );
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\server\share\repo")),
            r"\\server\share\repo"
        );
        assert_eq!(
            display_path(Path::new(r"E:\code\Branchline")),
            r"E:\code\Branchline"
        );
    }

    #[test]
    fn supports_branch_compare_merge_queue_tags_and_stashes() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read current branch")
            .trim()
            .to_string();

        git_output(&repository.0, &["tag", "v0.1.0"]).expect("create tag");
        git_output(&repository.0, &["branch", "feat/compare"]).expect("create feature branch");
        switch_repository_branch(&path, "feat/compare").expect("switch feature branch");
        fs::write(repository.0.join("README.md"), "first\nfeature\n").expect("write feature");
        git_output(&repository.0, &["add", "README.md"]).expect("add feature");
        git_output(&repository.0, &["commit", "-m", "功能提交"]).expect("commit feature");

        let comparison =
            compare_repository_refs(&path, &base_branch, "feat/compare").expect("compare branches");
        assert_eq!(comparison.ahead, 1);
        assert_eq!(comparison.behind, 0);
        assert_eq!(comparison.files.len(), 1);
        assert!(
            !parse_compare_diff(&path, &base_branch, "feat/compare", "README.md", true)
                .expect("compare diff")
                .is_empty()
        );
        let reverse_comparison =
            compare_repository_refs(&path, "feat/compare", &base_branch).expect("reverse compare");
        assert_eq!(reverse_comparison.files.len(), 1);
        assert!(
            !parse_compare_diff(&path, "feat/compare", &base_branch, "README.md", true)
                .expect("reverse compare diff")
                .is_empty()
        );

        switch_repository_branch(&path, &base_branch).expect("switch base branch");
        let queue = load_merge_queue(&path).expect("load merge queue");
        let candidate = queue
            .candidates
            .iter()
            .find(|candidate| candidate.branch == "feat/compare")
            .expect("feature candidate");
        assert_eq!(candidate.ahead, 1);
        assert!(!candidate.merged);

        fs::write(repository.0.join("README.md"), "first\nstashed\n").expect("write stash");
        fs::write(repository.0.join("untracked.txt"), "untracked\n")
            .expect("write untracked stash file");
        create_repository_stash(&path, "测试暂存节点", true).expect("create stash");
        let snapshot = read_repository(&path).expect("read stashes and tags");
        assert_eq!(snapshot.tags, vec!["v0.1.0"]);
        assert_eq!(snapshot.stashes.len(), 1);
        assert!(snapshot.stashes[0].message.contains("测试暂存节点"));
        let stash_commit = snapshot
            .commits
            .iter()
            .find(|commit| commit.status.as_deref() == Some("stash"))
            .expect("stash commit in graph");
        assert!(stash_commit
            .branches
            .iter()
            .any(|reference| reference == "refs/stash"));
        assert!(stash_commit.parents.len() >= 2);
        assert!(snapshot
            .commits
            .iter()
            .any(|commit| commit.full_hash == stash_commit.parents[0]));
        for helper_parent in stash_commit.parents.iter().skip(1) {
            assert!(!snapshot
                .commits
                .iter()
                .any(|commit| &commit.full_hash == helper_parent));
        }

        let reference = snapshot.stashes[0].reference.clone();
        assert_eq!(snapshot.stashes[0].hash, stash_commit.full_hash);
        let stash_files = load_stash_files(&path, &reference).expect("load stash files");
        assert!(stash_files.iter().any(|file| file.path == "README.md"));
        assert!(stash_files.iter().any(|file| file.path == "untracked.txt"));
        assert!(!load_stash_file_diff(&path, &reference, "README.md", true)
            .expect("load tracked stash diff")
            .is_empty());
        assert!(
            !load_stash_file_diff(&path, &reference, "untracked.txt", true)
                .expect("load untracked stash diff")
                .is_empty()
        );
        apply_repository_stash(&path, &reference, false).expect("apply stash");
        assert!(fs::read_to_string(repository.0.join("README.md"))
            .expect("read applied stash")
            .contains("stashed"));
        git_output(&repository.0, &["restore", "README.md"]).expect("restore file");
        drop_repository_stash(&path, &reference).expect("drop stash");
        assert!(read_repository(&path)
            .expect("read dropped stash")
            .stashes
            .is_empty());
    }

    #[test]
    fn loads_stash_without_untracked_parent() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();

        fs::write(repository.0.join("README.md"), "first\ntracked stash\n")
            .expect("write tracked stash change");
        create_repository_stash(&path, "仅跟踪文件", false).expect("create tracked-only stash");
        assert!(git_output(&repository.0, &["rev-parse", "--verify", "stash@{0}^3"]).is_err());

        let files = load_stash_files(&path, "stash@{0}").expect("load tracked-only stash files");
        assert!(files.iter().any(|file| file.path == "README.md"));
        assert!(!load_stash_file_diff(&path, "stash@{0}", "README.md", true)
            .expect("load tracked-only stash diff")
            .is_empty());
    }

    #[test]
    fn manages_repository_worktree_lifecycle() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let worktree_path = repository.0.with_extension("linked-worktree");
        let worktree = worktree_path.to_string_lossy().to_string();

        create_repository_worktree(&path, &worktree, "feat/linked", true)
            .expect("create linked worktree");
        assert!(parse_worktrees(&repository.0)
            .iter()
            .any(|item| normalized_path_key(Path::new(&item.path))
                == normalized_path_key(&worktree_path)
                && item.branch.as_deref() == Some("feat/linked")));

        set_repository_worktree_lock(&path, &worktree, true).expect("lock linked worktree");
        assert!(parse_worktrees(&repository.0)
            .iter()
            .find(|item| normalized_path_key(Path::new(&item.path))
                == normalized_path_key(&worktree_path))
            .and_then(|item| item.locked.as_ref())
            .is_some());
        set_repository_worktree_lock(&path, &worktree, false).expect("unlock linked worktree");
        assert!(remove_repository_worktree(&path, &path).is_err());
        let source = test_repository();
        git_output(
            &worktree_path,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                &source.0.to_string_lossy(),
                "vendor/module",
            ],
        )
        .expect("add initialized submodule to linked worktree");
        fs::write(
            worktree_path.join("vendor/module/README.md"),
            "uncommitted submodule content\n",
        )
        .expect("modify submodule");

        remove_repository_worktree(&path, &worktree).expect("remove linked worktree");
        prune_repository_worktrees(&path).expect("prune linked worktrees");
        assert!(!worktree_path.exists());
        assert!(!worktree_path.join("vendor/module").exists());
    }

    #[test]
    fn load_commit_tree_files_reads_the_requested_tree() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        fs::create_dir_all(repository.0.join("src")).unwrap();
        fs::create_dir_all(repository.0.join("config")).unwrap();
        for (name, content) in [
            ("src/keep.ts", "export {}"),
            ("config/tool.toml", "enabled=true"),
            ("Dockerfile", "FROM scratch"),
            ("binary.png", "binary"),
            ("src/空 格.ts", "export {}"),
        ] {
            fs::write(repository.0.join(name), content).unwrap();
        }
        git_output(&repository.0, &["add", "."]).unwrap();
        git_output(&repository.0, &["commit", "-m", "tree fixture"]).unwrap();
        let revision = resolve_commit(&repository.0, "HEAD").unwrap();
        assert_eq!(
            load_commit_file_content(&path, &revision, "src/空 格.ts").unwrap(),
            "export {}"
        );
        assert!(load_commit_file_content(&path, &revision, "../outside.ts").is_err());
        fs::remove_file(repository.0.join("src/keep.ts")).unwrap();
        fs::write(repository.0.join("src/new.ts"), "new").unwrap();
        let paths = load_commit_tree_files(&path, &revision).expect("read exact commit tree");
        for expected in [
            "src/keep.ts",
            "config/tool.toml",
            "Dockerfile",
            "binary.png",
            "src/空 格.ts",
        ] {
            assert!(
                paths.iter().any(|path| path == expected),
                "missing {expected}"
            );
        }
        assert!(!paths.iter().any(|path| path == "src/new.ts"));
        assert!(load_commit_tree_files(&path, "--all").is_err());
    }

    #[test]
    fn loads_image_versions_and_encodes_base64() {
        let repository = test_repository();
        let root = &repository.0;
        let path = root.to_string_lossy().to_string();
        let bytes = vec![0x89, b'P', b'N', b'G', 0, 1, 2, 255];
        fs::write(root.join("image.png"), &bytes).unwrap();

        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_encode(&[0, 1, 2]), "AAEC");

        let worktree = load_file_image(&path, "image.png", "worktree", None)
            .expect("load worktree image")
            .expect("worktree image exists");
        assert_eq!(worktree.mime, "image/png");
        assert_eq!(worktree.byte_length, bytes.len());
        assert_eq!(worktree.data, base64_encode(&bytes));
        assert!(load_file_image(&path, "image.png", "index", None)
            .expect("load missing index image")
            .is_none());

        git_output(root, &["add", "image.png"]).unwrap();
        let index = load_file_image(&path, "image.png", "index", None)
            .expect("load index image")
            .expect("index image exists");
        assert_eq!(index.data, base64_encode(&bytes));

        git_output(root, &["commit", "-m", "image fixture"]).unwrap();
        let commit = load_file_image(&path, "image.png", "commit", Some("HEAD"))
            .expect("load commit image")
            .expect("commit image exists");
        assert_eq!(commit.data, base64_encode(&bytes));
        assert!(load_file_image(&path, "image.png", "commit", None)
            .expect("load commit image without revision")
            .is_none());
        assert!(
            load_file_image(&path, "image.png", "commit", Some("missing-revision"))
                .expect("ignore missing commit revision")
                .is_none()
        );

        fs::write(
            root.join("diagram.svg"),
            br#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#,
        )
        .unwrap();
        let svg = load_file_image(&path, "diagram.svg", "worktree", None)
            .expect("load svg")
            .expect("svg exists");
        assert_eq!(svg.mime, "image/svg+xml");

        assert!(load_file_image(&path, "README.md", "worktree", None)
            .expect("ignore non-image")
            .is_none());
        assert!(load_file_image(&path, "missing.png", "worktree", None)
            .expect("ignore missing image")
            .is_none());
        assert!(load_file_image(&path, "../outside.png", "worktree", None).is_err());
        assert!(load_file_image(&path, "image.png", "unsupported", None).is_err());
    }

    #[test]
    fn repository_default_branch_uses_the_origin_head_symbolic_ref() {
        let repository = test_repository();
        git_output(
            &repository.0,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/trunk",
            ],
        )
        .expect("set origin default branch");
        assert_eq!(
            repository_default_branch(&repository.0),
            Some("trunk".into())
        );
        let snapshot = read_repository(&repository.0.to_string_lossy()).expect("read repository");
        assert_eq!(snapshot.default_branch.as_deref(), Some("trunk"));
    }

    #[test]
    fn manages_repository_submodule_lifecycle() {
        let repository = test_repository();
        let submodule_source = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let source_path = submodule_source.0.to_string_lossy().to_string();
        git_output(
            &repository.0,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                &source_path,
                "vendor/module",
            ],
        )
        .expect("add lifecycle submodule");
        git_output(&repository.0, &["commit", "-am", "添加生命周期 Submodule"])
            .expect("commit lifecycle submodule");
        git_output(&repository.0, &["config", "protocol.file.allow", "always"])
            .expect("allow local submodule update");

        deinitialize_repository_submodule(&path, "vendor/module").expect("deinitialize submodule");
        assert_eq!(parse_submodules(&repository.0)[0].status, "uninitialized");
        initialize_repository_submodule(&path, "vendor/module").expect("initialize submodule");
        update_repository_submodule(&path, Some("vendor/module")).expect("update submodule");
        assert_eq!(parse_submodules(&repository.0)[0].status, "ok");
        sync_repository_submodules(&path).expect("sync submodules");
        assert!(initialize_repository_submodule(&path, "vendor/missing").is_err());
    }

    #[test]
    fn supports_scoped_stashes() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();

        fs::write(repository.0.join("staged.txt"), "staged\n").expect("write staged file");
        git_output(&repository.0, &["add", "staged.txt"]).expect("stage file");
        fs::write(repository.0.join("unstaged.txt"), "unstaged\n").expect("write unstaged file");
        create_scoped_repository_stash(&path, "staged", "仅已暂存").expect("stash staged");
        let snapshot = read_repository(&path).expect("read staged stash result");
        assert!(!snapshot.files.iter().any(|file| file.path == "staged.txt"));
        assert!(snapshot
            .files
            .iter()
            .any(|file| file.path == "unstaged.txt" && file.unstaged));

        fs::write(repository.0.join("index.txt"), "index\n").expect("write index file");
        git_output(&repository.0, &["add", "index.txt"]).expect("stage index file");
        create_scoped_repository_stash(&path, "unstaged", "仅未暂存").expect("stash unstaged");
        let snapshot = read_repository(&path).expect("read unstaged stash result");
        assert!(snapshot
            .files
            .iter()
            .any(|file| file.path == "index.txt" && file.staged));
        assert!(!snapshot
            .files
            .iter()
            .any(|file| file.path == "unstaged.txt"));
        assert_eq!(snapshot.stashes.len(), 2);
    }

    #[test]
    fn supports_commit_and_branch_context_actions() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read base branch")
            .trim()
            .to_string();
        create_repository_branch(&path, "feat/created").expect("create branch from context menu");
        assert!(parse_local_branches(&repository.0)
            .iter()
            .any(|branch| branch == "feat/created"));
        assert!(create_repository_branch(&path, "feat/created").is_err());
        delete_repository_branch(&path, "feat/created").expect("delete created branch");

        git_output(&repository.0, &["switch", "-c", "feat/cherry"]).expect("create cherry branch");
        fs::write(repository.0.join("cherry.txt"), "cherry\n").expect("write cherry file");
        git_output(&repository.0, &["add", "cherry.txt"]).expect("add cherry file");
        git_output(&repository.0, &["commit", "-m", "待挑选提交"]).expect("commit cherry file");
        let cherry_hash = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read cherry hash")
            .trim()
            .to_string();
        git_output(&repository.0, &["switch", &base_branch]).expect("switch base branch");
        cherry_pick_repository_commit(&path, &cherry_hash).expect("cherry-pick commit");
        assert!(repository.0.join("cherry.txt").exists());

        git_output(&repository.0, &["switch", "-c", "feat/merge"]).expect("create merge branch");
        fs::write(repository.0.join("merge.txt"), "merge\n").expect("write merge file");
        git_output(&repository.0, &["add", "merge.txt"]).expect("add merge file");
        git_output(&repository.0, &["commit", "-m", "待合并提交"]).expect("commit merge file");
        git_output(&repository.0, &["switch", &base_branch]).expect("switch base branch again");
        merge_repository_reference(&path, "feat/merge").expect("merge branch");
        assert!(repository.0.join("merge.txt").exists());

        let current_head = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read current head")
            .trim()
            .to_string();
        create_repository_tag(&path, "context-actions", &current_head).expect("create commit tag");
        assert!(parse_tags(&repository.0)
            .iter()
            .any(|tag| tag == "context-actions"));
        assert!(create_repository_tag(&path, "context-actions", &current_head).is_err());
        rebase_repository_onto(&path, &current_head).expect("rebase onto selected commit");

        fs::write(repository.0.join("reset.txt"), "reset\n").expect("write reset file");
        git_output(&repository.0, &["add", "reset.txt"]).expect("add reset file");
        git_output(&repository.0, &["commit", "-m", "待回退提交"]).expect("commit reset file");
        reset_repository_to_commit(&path, &current_head).expect("hard reset to selected commit");
        assert!(!repository.0.join("reset.txt").exists());
        assert!(!git_output(&repository.0, &["status", "--porcelain"])
            .expect("read reset status")
            .contains("reset.txt"));
        git_output(&repository.0, &["reset", "--hard", "HEAD"]).expect("clean reset result");
        let _ = fs::remove_file(repository.0.join("reset.txt"));

        delete_repository_branch(&path, "feat/merge").expect("delete merged branch");
        assert!(!parse_local_branches(&repository.0)
            .iter()
            .any(|branch| branch == "feat/merge"));
        assert!(delete_repository_branch(&path, &base_branch).is_err());
    }

    #[test]
    fn cherry_picks_merge_commit_with_selected_mainline() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read base branch")
            .trim()
            .to_string();
        let base = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read base commit")
            .trim()
            .to_string();

        git_output(&repository.0, &["switch", "-c", "feat/merge-pick", &base])
            .expect("create merge feature branch");
        fs::write(repository.0.join("merge-pick.txt"), "from feature\n")
            .expect("write merge feature file");
        git_output(&repository.0, &["add", "merge-pick.txt"]).expect("stage merge feature file");
        git_output(&repository.0, &["commit", "-m", "merge feature change"])
            .expect("commit merge feature change");

        git_output(&repository.0, &["switch", &base_branch]).expect("switch base branch");
        fs::write(repository.0.join("base-only.txt"), "from base\n").expect("write base-only file");
        git_output(&repository.0, &["add", "base-only.txt"]).expect("stage base-only file");
        git_output(&repository.0, &["commit", "-m", "base-only change"])
            .expect("commit base-only change");
        let first_parent = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read first merge parent")
            .trim()
            .to_string();
        git_output(
            &repository.0,
            &[
                "merge",
                "--no-ff",
                "feat/merge-pick",
                "-m",
                "create merge commit",
            ],
        )
        .expect("create merge commit");
        let merge_commit = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read merge commit")
            .trim()
            .to_string();
        let parents = git_output(
            &repository.0,
            &["rev-list", "--parents", "-n", "1", &merge_commit],
        )
        .expect("read merge parents")
        .split_whitespace()
        .count();
        assert_eq!(parents, 3);

        git_output(
            &repository.0,
            &["branch", "cherry-pick-merge-target", &first_parent],
        )
        .expect("create cherry-pick target branch");
        git_output(&repository.0, &["switch", "cherry-pick-merge-target"])
            .expect("switch cherry-pick target branch");
        assert!(cherry_pick_repository_commit(&path, &merge_commit).is_err());
        cherry_pick_repository_commit_with_mainline(&path, &merge_commit, Some(1))
            .expect("cherry-pick merge commit with first mainline");
        assert_eq!(
            fs::read_to_string(repository.0.join("merge-pick.txt"))
                .expect("read cherry-picked merge file")
                .replace("\r\n", "\n"),
            "from feature\n"
        );
        assert!(
            cherry_pick_repository_commit_with_mainline(&path, &merge_commit, Some(3)).is_err()
        );
    }

    #[test]
    fn cherry_pick_preserves_unrelated_worktree_changes() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read base branch")
            .trim()
            .to_string();

        git_output(&repository.0, &["switch", "-c", "feat/cherry-dirty"])
            .expect("create cherry feature branch");
        fs::write(repository.0.join("cherry.txt"), "cherry\n").expect("write cherry file");
        git_output(&repository.0, &["add", "cherry.txt"]).expect("stage cherry file");
        git_output(&repository.0, &["commit", "-m", "待挑选的独立修改"])
            .expect("commit cherry file");
        let cherry_hash = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read cherry hash")
            .trim()
            .to_string();
        git_output(&repository.0, &["switch", &base_branch]).expect("switch base branch");

        fs::write(repository.0.join("local.txt"), "local\n").expect("write local change");
        cherry_pick_repository_commit(&path, &cherry_hash)
            .expect("cherry-pick with unrelated local change");
        assert_eq!(
            fs::read_to_string(repository.0.join("local.txt"))
                .expect("read local change")
                .replace("\r\n", "\n"),
            "local\n"
        );
        assert!(repository.0.join("cherry.txt").exists());

        // Picking the same commit again creates Git's empty cherry-pick state;
        // the command should resolve it as a no-op instead of leaving the user
        // in an operation that has nothing to edit.
        cherry_pick_repository_commit(&path, &cherry_hash)
            .expect("empty cherry-pick should be skipped");
        assert!(read_repository(&path)
            .expect("read after empty cherry-pick")
            .operation
            .is_none());
    }

    #[test]
    fn continues_empty_cherry_pick_by_skipping_it() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read base branch")
            .trim()
            .to_string();
        git_output(&repository.0, &["switch", "-c", "feat/empty-continue"])
            .expect("create empty continue branch");
        fs::write(repository.0.join("empty.txt"), "empty\n").expect("write empty test file");
        git_output(&repository.0, &["add", "empty.txt"]).expect("stage empty test file");
        git_output(&repository.0, &["commit", "-m", "empty continue source"])
            .expect("commit empty continue source");
        let cherry_hash = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read empty continue hash")
            .trim()
            .to_string();
        git_output(&repository.0, &["switch", &base_branch]).expect("switch empty continue base");
        cherry_pick_repository_commit(&path, &cherry_hash).expect("initial empty continue pick");
        git_output(&repository.0, &["cherry-pick", &cherry_hash])
            .expect_err("second pick should be empty");
        assert_eq!(
            read_repository(&path)
                .expect("read empty operation")
                .operation
                .as_ref()
                .map(|operation| operation.kind.as_str()),
            Some("cherry-pick")
        );
        continue_repository_operation(&path).expect("continue should skip empty cherry-pick");
        assert!(read_repository(&path)
            .expect("read completed empty operation")
            .operation
            .is_none());
    }

    #[test]
    fn cherry_pick_conflict_exposes_cherry_pick_operation() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read base branch")
            .trim()
            .to_string();

        git_output(&repository.0, &["switch", "-c", "feat/cherry-conflict"])
            .expect("create cherry conflict branch");
        fs::write(repository.0.join("README.md"), "feature version\n")
            .expect("write feature version");
        git_output(
            &repository.0,
            &["commit", "-am", "feature conflict", "-m", "picked body"],
        )
        .expect("commit feature conflict");
        let cherry_hash = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read conflict cherry hash")
            .trim()
            .to_string();
        git_output(&repository.0, &["switch", &base_branch]).expect("switch base branch");
        fs::write(repository.0.join("README.md"), "main version\n").expect("write main version");
        git_output(&repository.0, &["commit", "-am", "main conflict"])
            .expect("commit main conflict");

        cherry_pick_repository_commit(&path, &cherry_hash)
            .expect_err("cherry-pick should conflict");
        let snapshot = read_repository(&path).expect("read cherry-pick conflict state");
        assert!(snapshot.files.iter().any(|file| file.path == "README.md"));
        let operation = snapshot.operation.expect("cherry-pick operation");
        assert_eq!(operation.kind, "cherry-pick");
        assert_eq!(
            operation.message.as_deref(),
            Some("feature conflict\n\npicked body")
        );
        assert_eq!(operation.conflicts, vec!["README.md"]);
        abort_repository_operation(&path).expect("abort cherry-pick conflict");
    }

    #[test]
    fn cherry_pick_automatically_keeps_current_gitlink_on_conflict() {
        let repository = test_repository();
        let submodule = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read base branch")
            .trim()
            .to_string();
        let initial = git_output(&submodule.0, &["rev-parse", "HEAD"])
            .expect("read initial submodule commit")
            .trim()
            .to_string();
        let submodule_path = submodule.0.to_string_lossy().to_string();
        git_output(
            &repository.0,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                &submodule_path,
                "apps/planning",
            ],
        )
        .expect("add submodule");
        let checkout = repository.0.join("apps/planning");
        git_output(&checkout, &["checkout", &initial]).expect("checkout initial submodule commit");
        git_output(&repository.0, &["add", ".gitmodules", "apps/planning"])
            .expect("stage initial submodule");
        git_output(&repository.0, &["commit", "-m", "add planning submodule"])
            .expect("commit initial submodule");

        git_output(&repository.0, &["switch", "-c", "feat/planning-pick"])
            .expect("create cherry-pick source branch");
        fs::write(submodule.0.join("feature.txt"), "feature\n")
            .expect("write feature submodule change");
        git_output(&submodule.0, &["add", "feature.txt"]).expect("stage feature submodule change");
        git_output(&submodule.0, &["commit", "-m", "feature planning"])
            .expect("commit feature submodule change");
        let feature_pointer = git_output(&submodule.0, &["rev-parse", "HEAD"])
            .expect("read feature submodule commit")
            .trim()
            .to_string();
        git_output(&checkout, &["fetch", "origin"]).expect("fetch feature submodule commit");
        git_output(&checkout, &["checkout", &feature_pointer]).expect("checkout feature pointer");
        git_output(&repository.0, &["add", "apps/planning"]).expect("stage feature pointer");
        git_output(&repository.0, &["commit", "-m", "update feature planning"])
            .expect("commit feature pointer");
        let cherry_hash = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("read cherry-pick commit")
            .trim()
            .to_string();

        git_output(&repository.0, &["switch", &base_branch]).expect("switch current branch");
        git_output(
            &submodule.0,
            &["switch", "-c", "current-planning", &initial],
        )
        .expect("create divergent current submodule branch");
        fs::write(submodule.0.join("current.txt"), "current\n")
            .expect("write current submodule change");
        git_output(&submodule.0, &["add", "current.txt"]).expect("stage current submodule change");
        git_output(&submodule.0, &["commit", "-m", "current planning"])
            .expect("commit current submodule change");
        let current_pointer = git_output(&submodule.0, &["rev-parse", "HEAD"])
            .expect("read current submodule commit")
            .trim()
            .to_string();
        git_output(&checkout, &["fetch", "origin"]).expect("fetch current submodule commit");
        git_output(&checkout, &["checkout", &current_pointer]).expect("checkout current pointer");
        git_output(&repository.0, &["add", "apps/planning"]).expect("stage current pointer");
        git_output(&repository.0, &["commit", "-m", "update current planning"])
            .expect("commit current pointer");

        cherry_pick_repository_commit(&path, &cherry_hash)
            .expect_err("cherry-pick should conflict");

        assert!(!unresolved_paths(&repository.0)
            .iter()
            .any(|conflict| conflict == "apps/planning"));
        let stage = git_output(
            &repository.0,
            &["ls-files", "--stage", "--", "apps/planning"],
        )
        .expect("read staged current pointer");
        assert_eq!(
            stage.trim(),
            format!("160000 {current_pointer} 0\tapps/planning")
        );
    }

    #[test]
    fn merge_preserves_unrelated_worktree_changes() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read base branch")
            .trim()
            .to_string();

        git_output(&repository.0, &["switch", "-c", "feat/unrelated-merge"])
            .expect("create merge branch");
        fs::write(repository.0.join("merged.txt"), "merged\n").expect("write merged file");
        git_output(&repository.0, &["add", "merged.txt"]).expect("add merged file");
        git_output(&repository.0, &["commit", "-m", "新增合并文件"]).expect("commit merged file");
        git_output(&repository.0, &["switch", &base_branch]).expect("switch base branch");

        fs::write(repository.0.join("README.md"), "local change\n")
            .expect("write unrelated local change");
        merge_repository_reference(&path, "feat/unrelated-merge")
            .expect("merge with unrelated local change");

        assert_eq!(
            fs::read_to_string(repository.0.join("README.md")).expect("read local change"),
            "local change\n"
        );
        assert!(repository.0.join("merged.txt").exists());
        assert!(git_output(&repository.0, &["status", "--porcelain"])
            .expect("read status")
            .contains("README.md"));
    }

    #[test]
    fn merge_automatically_stages_gitlink_conflicts_with_current_reference() {
        let repository = test_repository();
        let submodule = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read base branch")
            .trim()
            .to_string();
        let initial_gitlink = git_output(&submodule.0, &["rev-parse", "HEAD"])
            .expect("read initial gitlink")
            .trim()
            .to_string();

        git_output(&submodule.0, &["switch", "-c", "left"]).expect("create left source branch");
        fs::write(submodule.0.join("left.txt"), "left\n").expect("write left source change");
        git_output(&submodule.0, &["add", "left.txt"]).expect("stage left source change");
        git_output(&submodule.0, &["commit", "-m", "left source commit"])
            .expect("commit left source change");
        let left_gitlink = git_output(&submodule.0, &["rev-parse", "HEAD"])
            .expect("read left gitlink")
            .trim()
            .to_string();

        git_output(&submodule.0, &["switch", "-c", "right", &initial_gitlink])
            .expect("create right source branch");
        fs::write(submodule.0.join("right.txt"), "right\n").expect("write right source change");
        git_output(&submodule.0, &["add", "right.txt"]).expect("stage right source change");
        git_output(&submodule.0, &["commit", "-m", "right source commit"])
            .expect("commit right source change");
        let right_gitlink = git_output(&submodule.0, &["rev-parse", "HEAD"])
            .expect("read right gitlink")
            .trim()
            .to_string();

        let submodule_path = submodule.0.to_string_lossy().to_string();
        git_output(
            &repository.0,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                &submodule_path,
                "vendor/module",
            ],
        )
        .expect("add test submodule");
        let checkout = repository.0.join("vendor/module");
        git_output(&checkout, &["checkout", &initial_gitlink]).expect("checkout initial gitlink");
        git_output(&repository.0, &["add", ".gitmodules", "vendor/module"])
            .expect("stage initial submodule");
        git_output(&repository.0, &["commit", "-m", "添加 Submodule 引用"])
            .expect("commit initial gitlink");

        git_output(&repository.0, &["switch", "-c", "feat/gitlink"])
            .expect("create feature branch");
        git_output(&checkout, &["checkout", &left_gitlink]).expect("checkout feature gitlink");
        git_output(&repository.0, &["add", "vendor/module"]).expect("stage feature gitlink");
        git_output(&repository.0, &["commit", "-m", "更新 feature Gitlink"])
            .expect("commit feature gitlink");

        git_output(&repository.0, &["switch", &base_branch]).expect("switch base branch");
        git_output(&checkout, &["checkout", &right_gitlink]).expect("checkout current gitlink");
        git_output(&repository.0, &["add", "vendor/module"]).expect("stage current gitlink");
        git_output(&repository.0, &["commit", "-m", "更新 current Gitlink"])
            .expect("commit current gitlink");

        merge_repository_reference(&path, "feat/gitlink")
            .expect("gitlink-only merge should complete automatically");

        let snapshot = read_repository(&path).expect("read completed gitlink merge");
        assert!(
            snapshot.operation.is_none(),
            "merge operation should be complete"
        );
        let parents = git_output(&repository.0, &["rev-list", "--parents", "-n", "1", "HEAD"])
            .expect("read merge parents");
        assert_eq!(
            parents.split_whitespace().count(),
            3,
            "HEAD must be a merge commit"
        );

        assert!(
            unresolved_paths(&repository.0)
                .iter()
                .all(|conflict| conflict != "vendor/module"),
            "gitlink conflict should be staged automatically"
        );
        let stage = git_output(
            &repository.0,
            &["ls-files", "--stage", "--", "vendor/module"],
        )
        .expect("read staged gitlink");
        assert_eq!(
            stage.trim(),
            format!("160000 {right_gitlink} 0\tvendor/module"),
            "current branch gitlink must remain staged"
        );
    }

    #[test]
    fn fast_forwards_fetched_branches_without_network_or_checkout() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let current = git_output(&repository.0, &["branch", "--show-current"])
            .expect("current branch")
            .trim()
            .to_string();
        let before = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("initial commit")
            .trim()
            .to_string();
        for branch in ["sync", "diverged", "occupied", "untracked"] {
            git_output(&repository.0, &["branch", branch]).expect("create branch");
        }
        git_output(
            &repository.0,
            &[
                "remote",
                "add",
                "origin",
                "C:/nonexistent-branchline-remote",
            ],
        )
        .expect("configure unavailable remote");
        git_output(
            &repository.0,
            &["commit", "--allow-empty", "-m", "upstream update"],
        )
        .expect("upstream commit");
        let upstream = git_output(&repository.0, &["rev-parse", "HEAD"])
            .expect("upstream hash")
            .trim()
            .to_string();
        git_output(
            &repository.0,
            &["update-ref", "refs/remotes/origin/main", &upstream],
        )
        .expect("simulate completed Fetch");
        git_output(&repository.0, &["reset", "--hard", &before]).expect("restore current branch");
        for branch in [current.as_str(), "sync", "diverged", "occupied"] {
            git_output(
                &repository.0,
                &["branch", "--set-upstream-to", "origin/main", branch],
            )
            .expect("set upstream");
        }
        git_output(&repository.0, &["switch", "diverged"]).expect("switch diverged");
        git_output(
            &repository.0,
            &["commit", "--allow-empty", "-m", "local update"],
        )
        .expect("local commit");
        let diverged = git_output(&repository.0, &["rev-parse", "HEAD"]).expect("diverged hash");
        git_output(&repository.0, &["switch", &current]).expect("restore checkout");
        let worktree_path = repository
            .0
            .join("other-worktree")
            .to_string_lossy()
            .to_string();
        git_output(
            &repository.0,
            &["worktree", "add", &worktree_path, "occupied"],
        )
        .expect("checkout occupied branch elsewhere");
        fs::write(repository.0.join("README.md"), "local changes\n").expect("write local changes");
        let status = git_output(&repository.0, &["status", "--porcelain"]).expect("initial status");

        fast_forward_repository_branch(&path, "sync").expect("use fetched refs without network");
        assert_eq!(
            git_output(&repository.0, &["rev-parse", "sync"])
                .unwrap()
                .trim(),
            upstream
        );
        fast_forward_repository_branch(&path, "sync").expect("up-to-date is safe");
        for branch in [
            current.as_str(),
            "diverged",
            "occupied",
            "untracked",
            "missing",
        ] {
            assert!(
                fast_forward_repository_branch(&path, branch).is_err(),
                "must refuse {branch}"
            );
        }
        assert_eq!(
            git_output(&repository.0, &["rev-parse", "HEAD"])
                .unwrap()
                .trim(),
            before
        );
        assert_eq!(
            git_output(&repository.0, &["rev-parse", "diverged"]).unwrap(),
            diverged
        );
        assert_eq!(
            git_output(&repository.0, &["rev-parse", "occupied"])
                .unwrap()
                .trim(),
            before
        );
        assert_eq!(
            git_output(&repository.0, &["status", "--porcelain"]).unwrap(),
            status
        );
        assert_eq!(
            fs::read_to_string(repository.0.join("README.md")).unwrap(),
            "local changes\n"
        );
    }

    #[test]
    fn pulls_current_and_background_branches_with_fast_forward_only() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read base branch")
            .trim()
            .to_string();
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let remote = TestRepository(
            std::env::temp_dir().join(format!("branchline-remote-{}-{unique}", std::process::id())),
        );
        fs::create_dir_all(&remote.0).expect("create bare remote directory");
        git_output(&remote.0, &["init", "--bare"]).expect("init bare remote");
        let remote_path = remote.0.to_string_lossy().to_string();
        git_output(&repository.0, &["remote", "add", "origin", &remote_path]).expect("add origin");
        git_output(&repository.0, &["push", "-u", "origin", &base_branch])
            .expect("push base branch");
        assert!(read_repository(&path)
            .expect("read remote branches")
            .remote_branches
            .iter()
            .any(|branch| branch == &format!("origin/{base_branch}")));
        fs::write(repository.0.join("pushed.txt"), "pushed\n").expect("write pushed file");
        git_output(&repository.0, &["add", "pushed.txt"]).expect("add pushed file");
        git_output(&repository.0, &["commit", "-m", "推送测试"]).expect("commit pushed file");
        push_repository(&path).expect("push current branch");
        let local_head =
            git_output(&repository.0, &["rev-parse", "HEAD"]).expect("read local pushed head");
        let remote_head =
            git_output(&remote.0, &["rev-parse", &base_branch]).expect("read remote pushed head");
        assert_eq!(local_head.trim(), remote_head.trim());

        let peer = TestRepository(
            std::env::temp_dir().join(format!("branchline-peer-{}-{unique}", std::process::id())),
        );
        let peer_path = peer.0.to_string_lossy().to_string();
        git_output(&std::env::temp_dir(), &["clone", &remote_path, &peer_path])
            .expect("clone peer");
        git_output(&peer.0, &["config", "user.name", "Branchline Peer"]).expect("peer user name");
        git_output(&peer.0, &["config", "user.email", "peer@example.com"])
            .expect("peer user email");
        fs::write(peer.0.join("README.md"), "first\nremote\n").expect("write remote update");
        git_output(&peer.0, &["add", "README.md"]).expect("add remote update");
        git_output(&peer.0, &["commit", "-m", "远程更新"]).expect("commit remote update");
        git_output(&peer.0, &["push"]).expect("push remote update");

        fs::write(repository.0.join("README.md"), "first\nlocal\n")
            .expect("write overlapping local update");
        fetch_repository(&path).expect("fetch incoming file state");
        let incoming_snapshot = read_repository(&path).expect("read incoming file state");
        assert!(incoming_snapshot
            .files
            .iter()
            .any(|file| file.path == "README.md" && file.incoming));
        git_output(&repository.0, &["restore", "README.md"])
            .expect("restore incoming marker fixture");
        fs::write(repository.0.join("pushed.txt"), "pushed\nlocal staged\n")
            .expect("write staged local update");
        git_output(&repository.0, &["add", "pushed.txt"]).expect("stage local update");
        fs::write(repository.0.join("pull-draft.txt"), "untracked draft\n")
            .expect("write untracked local update");
        let stash_count = parse_stashes(&repository.0).len();
        pull_repository_branch(&path, &base_branch).expect("pull current branch");
        assert!(fs::read_to_string(repository.0.join("README.md"))
            .expect("read pulled file")
            .contains("remote"));
        let restored_status = git_output(&repository.0, &["status", "--porcelain"])
            .expect("read restored auto stash status");
        assert!(restored_status.lines().any(|line| line == "M  pushed.txt"));
        assert!(restored_status
            .lines()
            .any(|line| line == "?? pull-draft.txt"));
        assert_eq!(parse_stashes(&repository.0).len(), stash_count);
        git_output(&repository.0, &["reset", "--hard", "HEAD"])
            .expect("clean staged auto stash fixture");
        fs::remove_file(repository.0.join("pull-draft.txt"))
            .expect("clean untracked auto stash fixture");

        fs::write(peer.0.join("README.md"), "first\nremote\nremote second\n")
            .expect("write second remote update");
        git_output(&peer.0, &["add", "README.md"]).expect("add second remote update");
        git_output(&peer.0, &["commit", "-m", "远程追加更新"])
            .expect("commit second remote update");
        git_output(&peer.0, &["push"]).expect("push second remote update");
        fs::write(
            repository.0.join("README.md"),
            "local first\nfirst\nremote\n",
        )
        .expect("write cleanly mergeable local overlap");
        git_output(&repository.0, &["add", "README.md"])
            .expect("stage cleanly mergeable local overlap");
        pull_repository_branch(&path, &base_branch).expect("pull with automatic stash");
        let merged_content = fs::read_to_string(repository.0.join("README.md"))
            .expect("read automatically restored overlap");
        assert!(merged_content.contains("local first"));
        assert!(merged_content.contains("remote second"));
        assert!(git_output(&repository.0, &["status", "--porcelain"])
            .expect("read automatically restored staged overlap")
            .lines()
            .any(|line| line == "M  README.md"));
        assert_eq!(parse_stashes(&repository.0).len(), stash_count);
        git_output(&repository.0, &["reset", "--hard", "HEAD"])
            .expect("clean overlapping auto stash fixture");

        git_output(&repository.0, &["switch", "-c", "feat/pull"]).expect("create pull branch");
        fs::write(repository.0.join("branch.txt"), "local\n").expect("write branch file");
        git_output(&repository.0, &["add", "branch.txt"]).expect("add branch file");
        git_output(&repository.0, &["commit", "-m", "分支初始提交"]).expect("commit branch file");
        git_output(&repository.0, &["push", "-u", "origin", "feat/pull"])
            .expect("push pull branch");
        git_output(&repository.0, &["switch", &base_branch]).expect("switch base branch");

        git_output(&peer.0, &["fetch", "origin"]).expect("peer fetch branch");
        git_output(&peer.0, &["switch", "--track", "origin/feat/pull"])
            .expect("peer switch pull branch");
        fs::write(peer.0.join("branch.txt"), "local\nremote\n").expect("write branch update");
        git_output(&peer.0, &["add", "branch.txt"]).expect("add branch update");
        git_output(&peer.0, &["commit", "-m", "分支远程更新"]).expect("commit branch update");
        git_output(&peer.0, &["push"]).expect("push branch update");

        pull_repository_branch(&path, "feat/pull").expect("pull background branch");
        let local_hash =
            git_output(&repository.0, &["rev-parse", "feat/pull"]).expect("read local branch hash");
        let remote_hash = git_output(&repository.0, &["rev-parse", "origin/feat/pull"])
            .expect("read remote branch hash");
        assert_eq!(local_hash.trim(), remote_hash.trim());
        assert_eq!(
            git_output(&repository.0, &["branch", "--show-current"])
                .expect("read branch after background pull")
                .trim(),
            base_branch
        );

        git_output(&peer.0, &["switch", &base_branch]).expect("switch peer to base branch");
        fs::write(peer.0.join("README.md"), "first\nremote conflict\n")
            .expect("write conflicting remote update");
        git_output(&peer.0, &["add", "README.md"]).expect("add conflicting remote update");
        git_output(&peer.0, &["commit", "-m", "远程冲突更新"])
            .expect("commit conflicting remote update");
        git_output(&peer.0, &["push"]).expect("push conflicting remote update");
        fs::write(repository.0.join("README.md"), "first\nlocal conflict\n")
            .expect("write conflicting local update");
        let error = pull_repository_branch(&path, &base_branch)
            .expect_err("auto stash restore should report conflict");
        assert_eq!(error.code, "pull.restoreConflict");
        assert!(!error.diagnostic_text().is_empty());
        assert_eq!(parse_stashes(&repository.0).len(), stash_count + 1);
        assert!(git_output(&repository.0, &["status", "--porcelain"])
            .expect("read auto stash conflict status")
            .contains("README.md"));
    }

    #[test]
    fn filters_gitlinks_from_stash_paths() {
        let repository = test_repository();
        let submodule_source = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let source_path = submodule_source.0.to_string_lossy().to_string();
        git_output(
            &repository.0,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                &source_path,
                "vendor/module",
            ],
        )
        .expect("add test submodule");
        git_output(&repository.0, &["add", ".gitmodules", "vendor/module"])
            .expect("stage test submodule");
        git_output(&repository.0, &["commit", "-m", "添加 Gitlink"]).expect("commit gitlink entry");

        let submodule = repository.0.join("vendor/module");
        git_output(&submodule, &["config", "user.name", "Branchline Submodule"])
            .expect("configure submodule user name");
        git_output(
            &submodule,
            &["config", "user.email", "submodule@example.com"],
        )
        .expect("configure submodule user email");
        fs::write(submodule.join("submodule.txt"), "gitlink change\n")
            .expect("write submodule change");
        git_output(&submodule, &["add", "submodule.txt"]).expect("stage submodule change");
        git_output(&submodule, &["commit", "-m", "更新 Submodule"])
            .expect("commit submodule change");
        git_output(&repository.0, &["add", "vendor/module"]).expect("stage changed gitlink");
        fs::write(repository.0.join("README.md"), "first\nlocal change\n")
            .expect("write stashable file");

        let paths = stashable_changed_paths(&repository.0);
        assert!(paths.iter().any(|path| path == "README.md"));
        assert!(!paths.iter().any(|path| path == "vendor/module"));
        create_repository_stash(&path, "过滤 Gitlink", true).expect("create filtered stash");
        let status = git_output(&repository.0, &["status", "--porcelain"])
            .expect("read filtered stash status");
        assert!(status.contains("vendor/module"));
        assert!(!status.contains("README.md"));
        let stash_files = load_stash_files(&path, "stash@{0}").expect("read filtered stash files");
        assert!(stash_files.iter().any(|file| file.path == "README.md"));
        assert!(!stash_files.iter().any(|file| file.path == "vendor/module"));
    }

    #[test]
    fn includes_every_saved_stash_in_the_graph_and_hides_its_helper_commits() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        for index in 0..3 {
            fs::write(
                repository.0.join("README.md"),
                format!("stash change {index}\n"),
            )
            .expect("write tracked change");
            fs::write(
                repository.0.join("untracked.txt"),
                format!("untracked {index}\n"),
            )
            .expect("write untracked change");
            git_output(
                &repository.0,
                &["stash", "push", "-u", "-m", &format!("saved {index}")],
            )
            .expect("save stash");
        }
        let snapshot = read_repository(&path).expect("load all stash nodes");
        assert_eq!(snapshot.stashes.len(), 3);
        for stash in &snapshot.stashes {
            let position = snapshot
                .commits
                .iter()
                .position(|commit| commit.full_hash == stash.hash)
                .expect("every stash, including reflog-only entries, has a graph node");
            let commit = &snapshot.commits[position];
            assert_eq!(commit.status.as_deref(), Some("stash"));
            assert!(commit
                .branches
                .iter()
                .any(|reference| reference == &stash.reference || reference == "refs/stash"));
            assert_eq!(commit.parents.len(), 3);
            let parent_position = snapshot
                .commits
                .iter()
                .position(|parent| parent.full_hash == commit.parents[0])
                .expect("stash base remains visible");
            assert!(position < parent_position, "stash must precede its base");
            for helper in commit.parents.iter().skip(1) {
                assert!(!snapshot
                    .commits
                    .iter()
                    .any(|candidate| &candidate.full_hash == helper));
            }
            let files = load_stash_files(&path, &stash.reference).expect("inspect older stash");
            assert!(files.iter().any(|file| file.path == "README.md"));
            assert!(files.iter().any(|file| file.path == "untracked.txt"));
        }
        let unique: HashSet<_> = snapshot
            .commits
            .iter()
            .map(|commit| &commit.full_hash)
            .collect();
        assert_eq!(unique.len(), snapshot.commits.len());
    }

    #[test]
    fn preserves_merge_parents_and_branch_decorations_for_graph_layout() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read base branch")
            .trim()
            .to_string();

        git_output(&repository.0, &["switch", "-c", "feat/graph"]).expect("create feature branch");
        fs::write(repository.0.join("feature.txt"), "feature\n").expect("write feature file");
        git_output(&repository.0, &["add", "feature.txt"]).expect("add feature file");
        git_output(&repository.0, &["commit", "-m", "功能分支提交"])
            .expect("commit feature branch");

        git_output(&repository.0, &["switch", &base_branch]).expect("switch base branch");
        fs::write(repository.0.join("main.txt"), "main\n").expect("write main file");
        git_output(&repository.0, &["add", "main.txt"]).expect("add main file");
        git_output(&repository.0, &["commit", "-m", "主线提交"]).expect("commit main branch");
        git_output(
            &repository.0,
            &["merge", "--no-ff", "feat/graph", "-m", "合并功能分支"],
        )
        .expect("create merge commit");

        let snapshot = read_repository(&path).expect("read merge graph");
        let merge = snapshot
            .commits
            .iter()
            .find(|commit| commit.title == "合并功能分支")
            .expect("merge commit");
        assert_eq!(merge.parents.len(), 2);
        assert_eq!(merge.status.as_deref(), Some("merge"));
        assert!(merge.branches.iter().any(|branch| branch == &base_branch));

        let feature = snapshot
            .commits
            .iter()
            .find(|commit| commit.title == "功能分支提交")
            .expect("feature commit");
        assert!(feature.branches.iter().any(|branch| branch == "feat/graph"));
        assert_ne!(feature.lane, merge.lane);
    }

    #[test]
    fn supports_conflict_resolution_and_stepwise_rebase() {
        let repository = test_repository();
        let path = repository.0.to_string_lossy().to_string();
        let base_branch = git_output(&repository.0, &["branch", "--show-current"])
            .expect("read base branch")
            .trim()
            .to_string();

        git_output(&repository.0, &["switch", "-c", "feat/conflict"])
            .expect("create conflict branch");
        fs::write(repository.0.join("README.md"), "feature version\n")
            .expect("write feature version");
        git_output(&repository.0, &["add", "README.md"]).expect("add feature version");
        git_output(&repository.0, &["commit", "-m", "功能冲突提交"])
            .expect("commit feature version");
        git_output(&repository.0, &["switch", &base_branch]).expect("switch base branch");
        fs::write(repository.0.join("README.md"), "main version\n").expect("write main version");
        git_output(&repository.0, &["add", "README.md"]).expect("add main version");
        git_output(&repository.0, &["commit", "-m", "主线冲突提交"]).expect("commit main version");

        merge_repository_reference(&path, "feat/conflict").expect_err("merge should conflict");
        let snapshot = read_repository(&path).expect("read merge conflict state");
        let operation = snapshot.operation.expect("merge operation");
        assert_eq!(operation.kind, "merge");
        assert_eq!(operation.conflicts, vec!["README.md"]);
        let conflict = load_conflict_file(&path, "README.md").expect("load conflict content");
        assert!(conflict
            .base
            .as_deref()
            .is_some_and(|value| value.contains("first")));
        assert!(conflict
            .current
            .as_deref()
            .is_some_and(|value| value.contains("main version")));
        assert!(conflict
            .incoming
            .as_deref()
            .is_some_and(|value| value.contains("feature version")));
        let resolved = resolve_conflict_block(&path, "README.md", 0, "current")
            .expect("choose current merge conflict block");
        assert_eq!(resolved.replace("\r\n", "\n"), "main version\n");
        assert_eq!(
            fs::read_to_string(repository.0.join("README.md"))
                .expect("read resolved merge file")
                .replace("\r\n", "\n"),
            "main version\n"
        );
        assert!(read_repository(&path)
            .expect("read unresolved but edited merge file")
            .operation
            .is_some());
        stage_files(&path, &["README.md".into()], false).expect("stage resolved merge file");
        continue_repository_operation(&path).expect("continue merge");
        assert!(read_repository(&path)
            .expect("read completed merge")
            .operation
            .is_none());

        git_output(&repository.0, &["switch", "-c", "feat/rebase"]).expect("create rebase branch");
        fs::write(repository.0.join("route.txt"), "topic\n").expect("write topic route");
        git_output(&repository.0, &["add", "route.txt"]).expect("add topic route");
        git_output(&repository.0, &["commit", "-m", "待变基提交"]).expect("commit topic route");
        git_output(&repository.0, &["switch", &base_branch]).expect("switch base for rebase");
        fs::write(repository.0.join("route.txt"), "base\n").expect("write base route");
        git_output(&repository.0, &["add", "route.txt"]).expect("add base route");
        git_output(&repository.0, &["commit", "-m", "变基目标提交"]).expect("commit base route");
        git_output(&repository.0, &["switch", "feat/rebase"]).expect("switch rebase branch");

        let preview = preview_repository_rebase(&path, &base_branch).expect("preview rebase");
        assert_eq!(preview.branch, "feat/rebase");
        assert_eq!(preview.steps.len(), 1);
        assert_eq!(preview.steps[0].title, "待变基提交");
        rebase_repository_onto(&path, &base_branch).expect_err("rebase should conflict");
        let snapshot = read_repository(&path).expect("read rebase conflict state");
        let operation = snapshot.operation.expect("rebase operation");
        assert_eq!(operation.kind, "rebase");
        assert_eq!(operation.current_step, 1);
        assert_eq!(operation.total_steps, 1);
        assert_eq!(operation.steps.len(), 1);
        assert_eq!(operation.steps[0].status, "current");
        let conflict = load_conflict_file(&path, "route.txt").expect("load rebase conflict");
        assert_eq!(conflict.current_side, "rebase-target");
        assert!(conflict
            .incoming
            .as_deref()
            .is_some_and(|value| value.contains("topic")));
        resolve_conflict_file(&path, "route.txt", "incoming", None)
            .expect("choose replayed commit");
        stage_files(&path, &["route.txt".into()], false).expect("stage resolved rebase file");
        continue_repository_operation(&path).expect("continue rebase");
        assert!(read_repository(&path)
            .expect("read completed rebase")
            .operation
            .is_none());
    }

    #[test]
    fn classifies_all_porcelain_unmerged_statuses_as_conflicts() {
        for status in ["DD", "AU", "UD", "UA", "DU", "AA", "UU"] {
            assert_eq!(porcelain_file_type(status), "U", "status {status}");
        }
        assert_eq!(porcelain_file_type("A "), "A");
        assert_eq!(porcelain_file_type(" D"), "D");
        assert_eq!(porcelain_file_type(" M"), "M");
    }
}
