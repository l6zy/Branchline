use crate::{
    errors::ApplicationError,
    git::{git_poster_output, repository_root},
};
use serde::Serialize;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    path::Path,
};
use tauri::ipc::{InvokeBody, Request};
use tauri_plugin_dialog::DialogExt;

const MAX_GIT_OUTPUT: usize = 64 * 1024 * 1024;
const MAX_PNG_SIZE: usize = 100 * 1024 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PosterSource {
    history: String,
    tree: Option<Vec<PosterTreeGroup>>,
    content: Option<PosterContentProfile>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    shallow_merges: Vec<String>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct PosterContentProfile {
    source: u32,
    web_source: u32,
    native_source: u32,
    documents: u32,
    media: u32,
    config: u32,
    other: u32,
    small: u32,
    medium: u32,
    large: u32,
}

impl PosterContentProfile {
    fn count_file(&mut self, path: &[u8], size: Option<u64>) {
        let name = path
            .rsplit(|byte| *byte == b'/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let extension = name
            .iter()
            .rposition(|byte| *byte == b'.')
            .map_or(&[][..], |dot| &name[dot + 1..]);
        let count = match (name.as_slice(), extension) {
            (b"makefile" | b"dockerfile" | b"cmakelists.txt", _)
            | (
                _,
                b"json" | b"jsonc" | b"yaml" | b"yml" | b"toml" | b"ini" | b"cfg" | b"conf"
                | b"xml" | b"lock" | b"editorconfig" | b"gitignore" | b"gitattributes" | b"env",
            ) => &mut self.config,
            (b"readme" | b"license" | b"changelog" | b"copying" | b"authors" | b"notice", _)
            | (
                _,
                b"md" | b"mdx" | b"markdown" | b"rst" | b"adoc" | b"txt" | b"pdf" | b"doc"
                | b"docx",
            ) => &mut self.documents,
            (
                _,
                b"png" | b"jpg" | b"jpeg" | b"webp" | b"avif" | b"gif" | b"svg" | b"ico" | b"bmp"
                | b"tiff" | b"mp3" | b"wav" | b"ogg" | b"flac" | b"mp4" | b"webm" | b"mov"
                | b"woff" | b"woff2" | b"ttf" | b"otf" | b"psd" | b"blend" | b"glb",
            ) => &mut self.media,
            (
                _,
                b"ts" | b"tsx" | b"js" | b"jsx" | b"mjs" | b"cjs" | b"mts" | b"cts" | b"html"
                | b"htm" | b"css" | b"scss" | b"sass" | b"less" | b"vue" | b"svelte",
            ) => {
                self.web_source += 1;
                &mut self.source
            }
            (_, b"rs" | b"c" | b"h" | b"cpp" | b"cc" | b"hpp" | b"go" | b"swift" | b"zig") => {
                self.native_source += 1;
                &mut self.source
            }
            (
                _,
                b"py" | b"pyi" | b"cs" | b"java" | b"kt" | b"kts" | b"rb" | b"php" | b"lua"
                | b"dart" | b"sh" | b"bash" | b"ps1" | b"bat" | b"sql" | b"r" | b"jl" | b"ipynb"
                | b"ex" | b"exs" | b"erl" | b"hs" | b"ml" | b"fs" | b"clj" | b"scala",
            ) => &mut self.source,
            _ => &mut self.other,
        };
        *count += 1;
        match size {
            Some(0..=4096) => self.small += 1,
            Some(4097..=65536) => self.medium += 1,
            Some(_) => self.large += 1,
            None => {}
        }
    }
}

fn summarize_poster_files(tree: &[u8]) -> (Vec<PosterTreeGroup>, PosterContentProfile) {
    let mut content = PosterContentProfile::default();
    let paths = tree.split(|byte| *byte == 0).filter_map(|record| {
        let mut fields = record.splitn(2, |byte| *byte == b'\t');
        let header = fields.next()?;
        let path = fields.next().filter(|path| !path.is_empty())?;
        let mut fields = header
            .split(u8::is_ascii_whitespace)
            .filter(|field| !field.is_empty());
        if matches!(fields.next(), Some(b"100644" | b"100755")) && fields.next() == Some(b"blob") {
            let size = fields
                .nth(1)
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .and_then(|size| size.parse().ok());
            content.count_file(path, size);
        }
        Some(path)
    });
    let groups = summarize_poster_tree(paths);
    (groups, content)
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
enum PosterTreeGroupKind {
    Directory,
    Files,
    Other,
}

#[derive(Serialize)]
struct PosterTreeGroup {
    kind: PosterTreeGroupKind,
    name: String,
    files: u32,
    children: Vec<PosterTreeGroup>,
}

impl PosterTreeGroup {
    fn new(kind: PosterTreeGroupKind, name: &[u8], files: u32) -> Self {
        Self {
            kind,
            name: String::from_utf8_lossy(name).into_owned(),
            files,
            children: Vec::new(),
        }
    }
}

#[derive(Default)]
struct DirectoryCounts<'a> {
    files: u32,
    direct_files: u32,
    children: HashMap<&'a [u8], u32>,
}

fn summarize_poster_tree<'a>(paths: impl Iterator<Item = &'a [u8]>) -> Vec<PosterTreeGroup> {
    const ROOT_DIRECTORY_LIMIT: usize = 4;
    const CHILD_DIRECTORY_LIMIT: usize = 3;

    let mut directories = HashMap::<&[u8], DirectoryCounts>::new();
    let mut root_files = 0;
    for path in paths.filter(|path| !path.is_empty()) {
        let mut parts = path.splitn(3, |byte| *byte == b'/');
        let root = parts.next().expect("nonempty path");
        let Some(next) = parts.next() else {
            root_files += 1;
            continue;
        };
        let directory = directories.entry(root).or_default();
        directory.files += 1;
        if parts.next().is_some() {
            *directory.children.entry(next).or_default() += 1;
        } else {
            directory.direct_files += 1;
        }
    }

    let mut directories: Vec<_> = directories.into_iter().collect();
    directories.sort_unstable_by(|(a, x), (b, y)| y.files.cmp(&x.files).then_with(|| a.cmp(b)));
    let mut groups: Vec<_> = directories
        .iter()
        .take(ROOT_DIRECTORY_LIMIT)
        .map(|(name, directory)| {
            let mut group =
                PosterTreeGroup::new(PosterTreeGroupKind::Directory, name, directory.files);
            let mut children: Vec<_> = directory.children.iter().collect();
            children.sort_unstable_by(|(a, x), (b, y)| y.cmp(x).then_with(|| a.cmp(b)));
            group.children = children
                .iter()
                .take(CHILD_DIRECTORY_LIMIT)
                .map(|(name, files)| {
                    PosterTreeGroup::new(PosterTreeGroupKind::Directory, name, **files)
                })
                .collect();
            let other = children
                .iter()
                .skip(CHILD_DIRECTORY_LIMIT)
                .map(|(_, files)| **files)
                .sum();
            if other > 0 {
                group
                    .children
                    .push(PosterTreeGroup::new(PosterTreeGroupKind::Other, b"", other));
            }
            if directory.direct_files > 0 {
                group.children.push(PosterTreeGroup::new(
                    PosterTreeGroupKind::Files,
                    b"",
                    directory.direct_files,
                ));
            }
            group
        })
        .collect();

    let other = directories
        .iter()
        .skip(ROOT_DIRECTORY_LIMIT)
        .map(|(_, directory)| directory.files)
        .sum();
    if other > 0 {
        groups.push(PosterTreeGroup::new(PosterTreeGroupKind::Other, b"", other));
    }
    if root_files > 0 {
        groups.push(PosterTreeGroup::new(
            PosterTreeGroupKind::Files,
            b"",
            root_files,
        ));
    }
    groups
}

fn read_poster_source(path: &str) -> Result<PosterSource, ApplicationError> {
    let root = repository_root(path)?;
    let head = git_poster_output(
        &root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "shallow",
            "--verify",
            "--quiet",
            "HEAD",
        ],
        None,
        64 * 1024,
    )
    .map_err(|error| {
        if error.code == "git.commandFailed" {
            ApplicationError::new("poster.empty")
        } else {
            error
        }
    })?;
    let head = String::from_utf8_lossy(&head);
    let (shallow_path, head_sha) = head
        .trim_end()
        .rsplit_once('\n')
        .ok_or_else(|| ApplicationError::new("poster.empty"))?;
    let history = git_poster_output(
        &root,
        &[
            "log",
            "--max-count=20001",
            "-z",
            "--no-notes",
            "--no-show-signature",
            "--no-color",
            "--no-patch",
            "--encoding=UTF-8",
            "--format=%x00%H%x00%aI%x00%aN%x00%aE%x00%s%x00%P",
            head_sha,
            "--",
        ],
        None,
        MAX_GIT_OUTPUT,
    )?;
    let history = String::from_utf8_lossy(&history).into_owned();
    let shallow_path = Path::new(shallow_path.trim_end_matches('\r'));
    let shallow_merges = read_shallow_merges(&root, shallow_path, &history)?;
    let (tree, content) = read_poster_tree(&root, head_sha)
        .ok()
        .map(|files| summarize_poster_files(&files))
        .unzip();
    Ok(PosterSource {
        history,
        tree,
        content,
        shallow_merges,
    })
}

fn read_poster_tree(root: &Path, head_sha: &str) -> Result<Vec<u8>, ApplicationError> {
    let promisor = git_poster_output(
        root,
        &[
            "config",
            "--null",
            "--get-regexp",
            r"^(extensions\.partialclone|remote\..*\.promisor)$",
        ],
        None,
        64 * 1024,
    )
    .is_ok_and(|config| has_promisor_remote(&config));
    // Older Git versions can attempt a fetch for each missing blob when asking for sizes.
    if !promisor {
        if let Ok(files) = git_poster_output(
            root,
            &["ls-tree", "-r", "-l", "-z", head_sha],
            None,
            MAX_GIT_OUTPUT,
        ) {
            return Ok(files);
        }
    }
    git_poster_output(
        root,
        &["ls-tree", "-r", "-z", head_sha],
        None,
        MAX_GIT_OUTPUT,
    )
}

fn has_promisor_remote(config: &[u8]) -> bool {
    config.split(|byte| *byte == 0).any(|record| {
        let record = String::from_utf8_lossy(record);
        let (key, value) = record
            .split_once('\n')
            .map_or((record.as_ref(), None), |(key, value)| (key, Some(value)));
        key == "extensions.partialclone"
            || (key.starts_with("remote.")
                && key.ends_with(".promisor")
                && value.is_none_or(|value| {
                    !matches!(
                        value.to_ascii_lowercase().as_str(),
                        "" | "false" | "no" | "off" | "0"
                    )
                }))
    })
}

fn read_shallow_merges(
    root: &Path,
    path: &Path,
    history: &str,
) -> Result<Vec<String>, ApplicationError> {
    let boundaries = match std::fs::read_to_string(path) {
        Ok(ids) => ids,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let boundaries: HashSet<_> = boundaries.lines().collect();
    let mut input = String::new();
    for sha in history.split('\0').skip(1).step_by(7) {
        if matches!(sha.len(), 40 | 64)
            && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
            && boundaries.contains(sha)
        {
            input.push_str(sha);
            input.push('\n');
        }
    }
    if input.is_empty() {
        return Ok(Vec::new());
    }
    // Git's raw format shows the real parent headers at shallow boundaries.
    let raw = git_poster_output(
        root,
        &[
            "log",
            "--no-walk",
            "--no-patch",
            "--no-notes",
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=raw",
            "--stdin",
        ],
        Some(input.as_bytes()),
        MAX_GIT_OUTPUT,
    )?;
    let raw = String::from_utf8_lossy(&raw);
    Ok(raw
        .split("\ncommit ")
        .filter_map(|record| {
            let mut lines = record.trim_start_matches("commit ").lines();
            let sha = lines.next()?;
            let parents = lines
                .take_while(|line| !line.is_empty())
                .filter(|line| line.starts_with("parent "));
            (parents.take(2).count() == 2).then(|| sha.to_owned())
        })
        .collect())
}

#[tauri::command]
pub async fn load_repository_poster_data(
    repository_path: String,
) -> Result<PosterSource, ApplicationError> {
    tauri::async_runtime::spawn_blocking(move || read_poster_source(&repository_path))
        .await
        .map_err(ApplicationError::native)?
}

#[tauri::command]
pub async fn save_repository_poster(
    window: tauri::Window,
    request: Request<'_>,
) -> Result<bool, ApplicationError> {
    let bytes = match request.body() {
        InvokeBody::Raw(bytes) => Cow::Borrowed(bytes.as_slice()),
        InvokeBody::Json(value) => {
            // Tauri's postMessage transport serializes ArrayBuffers as numeric arrays.
            let array = value
                .as_array()
                .filter(|array| array.len() <= MAX_PNG_SIZE)
                .ok_or_else(|| ApplicationError::new("poster.invalidPng"))?;
            let bytes = array
                .iter()
                .map(|value| value.as_u64().and_then(|byte| u8::try_from(byte).ok()))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| ApplicationError::new("poster.invalidPng"))?;
            Cow::Owned(bytes)
        }
    };
    if bytes.len() > MAX_PNG_SIZE || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(ApplicationError::new("poster.invalidPng"));
    }
    let filename = request
        .headers()
        .get("x-poster-filename")
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            value.len() <= 120
                && value.ends_with(".png")
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        })
        .unwrap_or("repository-poster.png")
        .to_owned();
    let bytes = bytes.into_owned();
    tauri::async_runtime::spawn_blocking(move || -> Result<bool, ApplicationError> {
        let Some(selected) = window
            .dialog()
            .file()
            .set_parent(&window)
            .set_file_name(filename)
            .add_filter("PNG", &["png"])
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = selected.into_path().map_err(ApplicationError::native)?;
        std::fs::write(path, bytes)?;
        Ok(true)
    })
    .await
    .map_err(ApplicationError::native)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_tracked_file_types_and_size_buckets() {
        let (groups, content) = summarize_poster_files(
            concat!(
                "100644 blob a 0\tarchive/odd\tname.RS\0",
                "100755 blob b 4096\tarchive/script.TSX\0",
                "100644 blob c 4097\tREADME\0",
                "100644 blob d 65536\tart/cover.SVG\0",
                "100644 blob e 65537\t.editorconfig\0",
                "100644 blob f BAD\tunknown\0",
                "120000 blob a 256\tlink.md\0",
                "160000 commit b -\twidget\0",
            )
            .as_bytes(),
        );

        assert_eq!(groups.iter().map(|group| group.files).sum::<u32>(), 8);
        assert_eq!((groups[0].name.as_str(), groups[0].files), ("archive", 2));
        assert_eq!(
            (
                content.source,
                content.documents,
                content.media,
                content.config,
                content.other
            ),
            (2, 1, 1, 1, 1)
        );
        assert_eq!((content.web_source, content.native_source), (1, 1));
        assert_eq!((content.small, content.medium, content.large), (2, 2, 1));
    }

    #[test]
    fn keeps_type_information_when_tree_records_have_no_sizes() {
        let (_, content) =
            summarize_poster_files(b"100644 blob a\tassets/\xff.png\x00100644 blob b\tMakefile\0");

        assert_eq!((content.media, content.config), (1, 1));
        assert_eq!((content.small, content.medium, content.large), (0, 0, 0));
    }

    #[test]
    fn detects_promisor_configuration_before_asking_git_for_sizes() {
        assert!(has_promisor_remote(b"extensions.partialclone\norigin\0"));
        assert!(has_promisor_remote(b"remote.example.promisor\0"));
        assert!(has_promisor_remote(b"remote.example.promisor\ntrue\0"));
        assert!(!has_promisor_remote(b"remote.example.promisor\nOff\0"));
        assert!(!has_promisor_remote(b""));
    }

    #[test]
    fn groups_paths_by_real_directories_and_keeps_root_files_separate() {
        let groups = summarize_poster_tree(
            concat!(
                "README.md\0",
                "apps/frontend/src/main.ts\0",
                "apps/frontend/src/app.ts\0",
                "apps/desktop/main.rs\0",
                "apps/notes\tfinal.txt\0",
                "packages/git-client/index.ts\0",
            )
            .as_bytes()
            .split(|byte| *byte == 0),
        );

        assert_eq!(
            groups
                .iter()
                .map(|group| (group.name.as_str(), group.files))
                .collect::<Vec<_>>(),
            vec![("apps", 4), ("packages", 1), ("", 1)]
        );
        assert_eq!(
            groups[0]
                .children
                .iter()
                .map(|item| (item.name.as_str(), item.files))
                .collect::<Vec<_>>(),
            vec![("frontend", 2), ("desktop", 1), ("", 1)]
        );
        assert_eq!(groups[1].children[0].name, "git-client");
        assert!(groups[2].children.is_empty());
    }

    #[test]
    fn rolls_up_overflow_without_losing_files() {
        let tree: String = (0..6)
            .flat_map(|root| (0..6).map(move |child| format!("root-{root}/child-{child}/file\0")))
            .collect();
        let groups = summarize_poster_tree(tree.as_bytes().split(|byte| *byte == 0));
        assert_eq!(groups.len(), 5);
        assert_eq!(groups.iter().map(|group| group.files).sum::<u32>(), 36);
        assert_eq!(groups[4].files, 12);
        assert_eq!(groups[0].children.len(), 4);
        assert_eq!(groups[0].children.last().unwrap().files, 3);
    }
}
