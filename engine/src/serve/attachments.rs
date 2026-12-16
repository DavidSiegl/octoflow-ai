//! A run's attachments: the files the human sends its agents with a message from the desktop app. POST
//! /agent/attachment saves each in the run directory's ATTACHMENTS_DIR ([`save`]); POST /agent/message names those
//! it is given at the end of the text the agent gets ([`message_text`]), so that the agent opens them by their paths,
//! as it opens its handoff files there. The run's files are on this machine (crate::serve::project_host), so they are
//! read and written directly, not through a Host.
//!
//! Nothing deletes an attachment: they go with the run directory, as `forget` deletes it.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use super::{error, Answer};
use crate::error::{os_error, OrchestratorError};

/// The most bytes one attachment may hold; POST /agent/attachment answers a longer body with 413. The desktop app
/// refuses a longer file before it uploads it (ui/src/attachments.ts, MAX_FILE_BYTES).
pub const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

/// The most bytes the attachments of one message may hold together, as their files' sizes when it is sent; POST
/// /agent/message answers more with 413. The desktop app refuses a file that would take a message past it
/// (ui/src/attachments.ts, MAX_MESSAGE_BYTES).
pub const MAX_MESSAGE_ATTACHMENTS_BYTES: u64 = 25 * 1024 * 1024;

/// The directory of a run directory that holds its attachments.
pub const ATTACHMENTS_DIR: &str = "attachments";

/// The line that opens the list of a message's attachments, each on a line of its own after it as `- <path>`. The
/// desktop app reads a human prompt's trailing list by it to show the files' names (ui/src/attachments.ts,
/// ATTACHED_FILES).
pub const ATTACHED_FILES: &str = "Attached files:";

/// The longest a saved attachment's name may be after its number and `-`, in bytes.
const MAX_NAME_BYTES: usize = 100;

/// Save bytes as an attachment of the run whose directory is run_dir, an absolute path, named after name, and give
/// the absolute path it was saved at: `<run_dir>/attachments/<n>-<safe name>`, n the number after the highest one the
/// directory's files start with (1 for the first), and the safe name name reduced as safe_name says. Creates the
/// directory when it is missing. Two saves at once get two numbers. Errors: the directory cannot be made or listed,
/// or is not a directory itself (real_dir), or the file cannot be created or written; a file that was created but not
/// written whole is removed.
pub fn save(run_dir: &str, name: &str, bytes: &[u8]) -> Result<String, OrchestratorError> {
    let dir = format!("{run_dir}/{ATTACHMENTS_DIR}");
    // create_dir refuses a link as it refuses any entry already there; real_dir then tells a link from a directory.
    match fs::create_dir(&dir) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => {
            return Err(OrchestratorError(format!("cannot make {dir}: {}", os_error(&e, None))));
        }
        _ => real_dir(&dir).map_err(OrchestratorError)?,
    };
    let name = safe_name(name);
    let mut n = highest_number(&dir)? + 1;
    loop {
        let path = format!("{dir}/{n}-{name}");
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            // Another save took the number since the directory was listed.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                n += 1;
                continue;
            }
            Err(e) => return Err(OrchestratorError(format!("cannot create {path}: {}", os_error(&e, None)))),
        };
        if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            // The cut file is no attachment; the write's error is the one to tell.
            let _ = fs::remove_file(&path);
            return Err(OrchestratorError(format!("cannot write {path}: {}", os_error(&e, None))));
        }
        return Ok(path);
    }
}

/// The text the agent gets for a message of text with the attachments at paths, of the run whose directory is
/// run_dir: text itself when paths is empty; else text, a blank line and the ATTACHED_FILES list of the files'
/// paths, each `<run_dir>/attachments/<its real name>`, spelt from run_dir as the run's handoff files are (RunState::dir)
/// so that it lies in the directory the agent was granted, or the list alone for a blank text. Errors: 403 for a path
/// that does not name a file directly in the run's attachments directory once its links and `..` are resolved
/// (another run's, one a link leads out of), or for a run whose attachments directory is missing or a link, 404 for
/// one that is not there, 413 when the files hold more than MAX_MESSAGE_ATTACHMENTS_BYTES together.
pub(super) fn message_text(run_dir: &str, text: &str, paths: &[String]) -> Result<String, Answer> {
    if paths.is_empty() {
        return Ok(text.to_string());
    }
    let spelt = format!("{run_dir}/{ATTACHMENTS_DIR}");
    // No attachments directory means no path can be in it.
    let dir = real_dir(&spelt).map_err(|why| (403, error(&why)))?;
    let mut listed = vec![];
    let mut total: u64 = 0;
    for path in paths {
        let (real, bytes) = attachment_in(&dir, path)?;
        total = total.saturating_add(bytes);
        // The real path's parent is dir, so it has a file name.
        let name = real.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        listed.push(format!("- {spelt}/{name}"));
    }
    if total > MAX_MESSAGE_ATTACHMENTS_BYTES {
        let why = format!("the attachments hold {total} bytes, over {MAX_MESSAGE_ATTACHMENTS_BYTES} together");
        return Err((413, error(&why)));
    }
    let list = format!("{ATTACHED_FILES}\n{}", listed.join("\n"));
    Ok(if text.trim().is_empty() { list } else { format!("{text}\n\n{list}") })
}

/// The real path of the file path names, and its size in bytes, when it is a file directly in dir, a canonical
/// path. Errors: as message_text's for one path.
fn attachment_in(dir: &Path, path: &str) -> Result<(PathBuf, u64), Answer> {
    let outside = || (403, error(&format!("{path} is not an attachment of the run")));
    if !Path::new(path).is_absolute() {
        return Err(outside());
    }
    let real = match fs::canonicalize(path) {
        Ok(real) => real,
        Err(e) if e.kind() == ErrorKind::NotFound => return Err((404, error(&format!("no attachment {path}")))),
        Err(_) => return Err(outside()),
    };
    if real.parent() != Some(dir) {
        return Err(outside());
    }
    match fs::metadata(&real) {
        Ok(meta) if meta.is_file() => Ok((real, meta.len())),
        Ok(_) => Err(outside()),
        Err(e) => Err((404, error(&format!("cannot read attachment {path}: {}", os_error(&e, None))))),
    }
}

/// The real path of dir, when it is a directory itself, not a link to one, as a run's attachments directory must be
/// so that no attachment is written or read outside the run directory. Errors: saying why it is not, or cannot be
/// looked at.
fn real_dir(dir: &str) -> Result<PathBuf, String> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() => {
            fs::canonicalize(dir).map_err(|e| format!("cannot resolve {dir}: {}", os_error(&e, None)))
        }
        Ok(_) => Err(format!("{dir} is not a directory of the run")),
        Err(e) => Err(format!("cannot look at {dir}: {}", os_error(&e, None))),
    }
}

/// The highest number a file of dir starts with before a `-`, 0 when none does; a number past u32::MAX counts as none,
/// so that the next one cannot overflow whatever names the run's agent leaves there. Errors: dir cannot be listed.
fn highest_number(dir: &str) -> Result<u64, OrchestratorError> {
    let listed = |e: std::io::Error| OrchestratorError(format!("cannot list {dir}: {}", os_error(&e, None)));
    let mut highest = 0;
    for entry in fs::read_dir(dir).map_err(listed)? {
        let name = entry.map_err(listed)?.file_name();
        let number = name.to_str().and_then(|name| name.split_once('-')).and_then(|(n, _)| n.parse::<u32>().ok());
        highest = highest.max(u64::from(number.unwrap_or(0)));
    }
    Ok(highest)
}

/// name as an attachment's file is named after it: its last path component, each character but an ASCII letter, a
/// digit, `.`, `_` and `-` made `_`, its leading dots dropped, cut to MAX_NAME_BYTES; "attachment" for a name with
/// nothing left.
fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let safe: String =
        last.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
    // Every character left is ASCII, so any byte count is a character boundary.
    let safe = safe.trim_start_matches('.');
    let safe = &safe[..safe.len().min(MAX_NAME_BYTES)];
    if safe.is_empty() {
        "attachment".to_string()
    } else {
        safe.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn an_attachments_directory_that_is_a_link_is_neither_written_nor_listed() {
        let (run, elsewhere) = (TempDir::new(), TempDir::new());
        std::os::unix::fs::symlink(elsewhere.path(), run.join(ATTACHMENTS_DIR)).unwrap();
        std::fs::write(elsewhere.join("1-a.txt"), "a").unwrap();

        let saved = save(&run.path(), "b.txt", b"b");
        let sent = message_text(&run.path(), "x", &[run.join(&format!("{ATTACHMENTS_DIR}/1-a.txt"))]);

        assert!(saved.unwrap_err().0.ends_with("is not a directory of the run"));
        assert_eq!(sent.unwrap_err().0, 403);
        assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 1, "nothing was written through the link");
    }

    #[test]
    fn a_message_names_its_attachments_by_the_run_directory_as_it_is_spelt_not_its_real_path() {
        let (real, links) = (TempDir::new(), TempDir::new());
        let run = links.join("run");
        std::os::unix::fs::symlink(real.path(), &run).unwrap();
        let saved = save(&run, "a.txt", b"a").unwrap();

        let sent = message_text(&run, "see", std::slice::from_ref(&saved)).unwrap();

        assert_eq!(saved, format!("{run}/{ATTACHMENTS_DIR}/1-a.txt"));
        assert_eq!(sent, format!("see\n\n{ATTACHED_FILES}\n- {saved}"));
    }

    #[test]
    fn a_number_too_high_for_the_next_is_counted_as_none() {
        let run = TempDir::new();
        std::fs::create_dir(run.join(ATTACHMENTS_DIR)).unwrap();
        std::fs::write(run.join(&format!("{ATTACHMENTS_DIR}/18446744073709551615-x")), "x").unwrap();
        std::fs::write(run.join(&format!("{ATTACHMENTS_DIR}/7-y")), "y").unwrap();

        assert_eq!(save(&run.path(), "z", b"z").unwrap(), run.join(&format!("{ATTACHMENTS_DIR}/8-z")));
    }

    #[test]
    fn a_name_keeps_only_safe_characters_and_no_leading_dot() {
        assert_eq!(safe_name("screen shot (1).png"), "screen_shot__1_.png");
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("..\\x\\.hidden"), "hidden");
        assert_eq!(safe_name("..."), "attachment");
        assert_eq!(safe_name("Grüße.txt"), "Gr__e.txt");
        assert_eq!(safe_name(&"a".repeat(300)).len(), MAX_NAME_BYTES);
    }
}
