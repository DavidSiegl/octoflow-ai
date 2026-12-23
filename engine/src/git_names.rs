//! What git takes for a commit's or a branch's name, judged from the text alone, so that text from outside the engine
//! (a saved state.json, GitHub's answer) is refused before a git command gets it as an argument.

/// Whether text is a full commit id: 40 to 64 lowercase hex digits, as SHA-1 and SHA-256 repositories write them.
pub(crate) fn is_commit_id(text: &str) -> bool {
    (40..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether git lets a branch be made with the name text, as `git check-ref-format --branch` judges it (its manual lists
/// the rules); git is not asked, so text that would be an option of its never reaches it. Such a name starts with no
/// `-` and is never empty.
pub(crate) fn is_branch_name(text: &str) -> bool {
    let refused = |c: char| c.is_ascii_control() || " ~^:?*[\\".contains(c);
    let component = |part: &str| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock");
    text != "HEAD"
        && !text.starts_with('-')
        && !text.ends_with('.')
        && !text.contains("..")
        && !text.contains("@{")
        && !text.contains(refused)
        && text.split('/').all(component)
}
