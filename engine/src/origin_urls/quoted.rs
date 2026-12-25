//! Taking the logins of origin's URLs out of what git, or a program it starts, says of them.
//!
//! git leaves a login out of the URLs it names in most errors, not in all, and hands ssh and curl parts of a URL that
//! they name in theirs. So each part that one of them may name is looked for, in each way they write it.

use super::{is_host_and_path, kept, port_is_none_or_number, HIDDEN, NOT_SHOWN};

/// said, what git, or a program it starts, printed about a remote whose URLs are urls, each as git gives it, without
/// their passwords and HTTP user names: a login that git reads in a URL is left out, and a URL that url_shown does not
/// show, or a part of it that may hold a login, is replaced by words that say so, which still name github.com where it
/// did. An ssh user name without a password stays. said comes back as it is when no URL has a login or may hold one;
/// one whose ssh user name is `git`, without a password, holds none, whatever `@` its path has.
pub fn without_logins(said: &str, urls: &[String]) -> String {
    let parts: Vec<Part> = urls.iter().flat_map(|url| parts_to_hide(url)).collect();
    if parts.is_empty() {
        return said.to_string();
    }
    let readings = [as_written, percent_decoded, backslash_decoded].map(|decode| Reading::new(said.as_bytes(), decode));
    let mut found: Vec<Found> =
        readings.iter().flat_map(|reading| parts.iter().flat_map(|part| reading.find(part))).collect();
    found.sort_by_key(|found| found.start);
    let mut apart: Vec<Found> = vec![];
    for next in found {
        match apart.last_mut() {
            Some(last) if next.start <= last.end => {
                last.end = last.end.max(next.end);
                last.left_out &= next.left_out;
            }
            _ => apart.push(next),
        }
    }
    // As bytes: a part may start or end within a character.
    let mut shown: Vec<u8> = vec![];
    let mut done = 0;
    for Found { start, end, left_out } in apart {
        shown.extend(&said.as_bytes()[done..start]);
        if !left_out {
            shown.extend(words_for(&said.as_bytes()[start..end]).bytes());
        }
        done = end;
    }
    shown.extend(&said.as_bytes()[done..]);
    String::from_utf8_lossy(&shown).into_owned()
}

/// What stands in place of hidden, a part that may hold a login. It names github.com where hidden does, by which
/// crate::workflow::reaching_origin says what to check.
fn words_for(hidden: &[u8]) -> String {
    match String::from_utf8_lossy(hidden).contains(GITHUB) {
        true => HIDDEN.replacen("a URL", &format!("a {GITHUB} URL"), 1),
        false => HIDDEN.to_string(),
    }
}

const GITHUB: &str = "github.com";

/// A part of a URL that is not to be shown.
struct Part {
    /// Its bytes, with nothing percent-encoded.
    text: Vec<u8>,
    /// Whether it is a login with its `@`, which is left out; any other part is replaced by words_for's.
    left_out: bool,
    /// What it is hidden after, one of these; empty for a part that is hidden wherever it stands as words of its own.
    after: &'static [&'static str],
}

impl Part {
    fn anywhere(text: &[u8]) -> Part {
        Part { text: text.to_vec(), left_out: false, after: &[] }
    }
}

/// What a URL, git's credential prompt and git's own look-up of a host have before a user name without a password that is
/// not ssh's: ssh names its own, which may be the same, at the start of a line.
const BEFORE_USER_NAME: &[&str] = &["/", "@", "look up "];

/// What curl, ssh and git write before the name of a host they cannot reach. A user name that git takes for a host is
/// hidden after these alone, as it may be any word.
const BEFORE_HOST: &[&str] = &["host: ", "hostname ", "connect to ", "look up "];

/// The parts of url to hide, as without_logins says; none when it has no login and none may be in it.
fn parts_to_hide(url: &str) -> Vec<Part> {
    let kept = kept(url);
    let is_ssh = is_host_and_path(url) || ["ssh://", "git+ssh://", "ssh+git://"].iter().any(|s| url.starts_with(s));
    if kept == url || (is_ssh && is_of_git_alone(url)) {
        return vec![];
    }
    let may_hold_more = kept.starts_with(NOT_SHOWN);
    // git splits an HTTP URL first and decodes the pieces, and an ssh one the other way round.
    let decoded = Reading::new(url.as_bytes(), percent_decoded).bytes;
    let mut parts = split(url.as_bytes(), is_ssh, may_hold_more);
    for part in &mut parts {
        part.text = Reading::new(&part.text, percent_decoded).bytes;
    }
    parts.extend(split(&decoded, is_ssh, may_hold_more));
    parts
}

/// Whether the login of url, one git has ssh reach, is `git` without a password: the one that forges give everyone.
fn is_of_git_alone(url: &str) -> bool {
    match url.split_once("://") {
        Some((_, address)) => {
            let authority = address.split('/').next().unwrap_or_default();
            authority.rsplit_once('@').is_some_and(|(login, _)| login == "git")
        }
        None => url.starts_with("git@"),
    }
}

/// The parts of url to hide, split as it is: its logins alone, or with may_hold_more also what git, ssh and curl name
/// of a URL in which they may read a login elsewhere than its writer put it.
fn split(url: &[u8], is_ssh: bool, may_hold_more: bool) -> Vec<Part> {
    let scheme = position(url, b"://").map(|at| at + 3);
    let address = &url[scheme.or_else(|| position(url, b"::").map(|at| at + 2)).unwrap_or(0)..];
    let address = &address[address.iter().take_while(|&&b| scheme.is_some() && b == b'/').count()..];
    let authority_end = scheme.and_then(|_| position(address, b"/")).unwrap_or(address.len());
    let (authority, path) = address.split_at(authority_end);
    let mut parts = logins(authority, is_ssh);
    if !may_hold_more {
        return parts;
    }
    parts.extend([url, address].map(Part::anywhere));
    if scheme.is_none() {
        // ssh's host:path, of which the host's machine names the path.
        let path = position(address, b":").map(|at| &address[at + 1..]).filter(|path| path.contains(&b'@'));
        parts.extend(path.map(Part::anywhere));
        return parts;
    }
    let host_and_port = authority.rsplit(|&b| b == b'@').next().unwrap_or_default();
    let host_end = position(host_and_port, b":").unwrap_or(host_and_port.len());
    if !port_is_none_or_number(&format!("x://{}", String::from_utf8_lossy(host_and_port))) {
        parts.extend([host_and_port, &host_and_port[host_end..]].map(Part::anywhere));
    }
    if path.contains(&b'@') {
        parts.push(Part::anywhere(path));
        // git leaves out what stands before the first `@`, where that is in the authority.
        let after_first = position(authority, b"@").map(|at| &address[at + 1..]);
        parts.extend(after_first.map(Part::anywhere));
        let host = &host_and_port[..host_end];
        if host != GITHUB.as_bytes() {
            parts.push(Part { after: BEFORE_HOST, ..Part::anywhere(host) });
        }
    }
    parts.retain(|part| part.text.len() > 1);
    parts
}

/// What may be read as a login in text, a URL's part that has them, each with the `@` after it: from the start or from
/// after an `@`, to a later one; and the user name before the first colon, with an `@`, as git's credential prompt
/// names it. For ssh, no user name alone.
fn logins(text: &[u8], is_ssh: bool) -> Vec<Part> {
    let ats: Vec<usize> = (0..text.len()).filter(|&i| text[i] == b'@').collect();
    let Some(&first) = ats.first() else { return vec![] };
    let starts = std::iter::once(0).chain(ats.iter().map(|at| at + 1));
    let mut found: Vec<Vec<u8>> = starts
        .flat_map(|start| ats.iter().filter(move |&&at| at > start).map(move |&at| (start, at)))
        .filter(|&(start, at)| !is_ssh || start > 0 || text[..at].contains(&b':'))
        .map(|(start, at)| text[start..=at].to_vec())
        .collect();
    if let Some(colon) = position(&text[..first], b":").filter(|&colon| !is_ssh && colon > 0) {
        found.push([&text[..colon], b"@"].concat());
    }
    let after = |login: &[u8]| if is_ssh || login.contains(&b':') { &[] } else { BEFORE_USER_NAME };
    found.into_iter().map(|text| Part { after: after(&text), text, left_out: true }).collect()
}

/// Where part first is in text.
fn position(text: &[u8], part: &[u8]) -> Option<usize> {
    text.windows(part.len()).position(|window| window == part)
}

/// What a place in a text holds, where it is written as more than one byte: the byte it stands for, and the length it
/// is written in.
type Decode = fn(&[u8]) -> Option<(u8, usize)>;

/// Nothing is written otherwise than it is.
fn as_written(_: &[u8]) -> Option<(u8, usize)> {
    None
}

/// `%2F`, as in a URL.
fn percent_decoded(text: &[u8]) -> Option<(u8, usize)> {
    let digits = text.strip_prefix(b"%")?.get(..2).filter(|digits| digits.iter().all(u8::is_ascii_hexdigit))?;
    Some((u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?, 3))
}

/// `\\` and `\303`, as ssh writes a backslash, and each byte that is not ASCII, in its messages.
fn backslash_decoded(text: &[u8]) -> Option<(u8, usize)> {
    let escaped = text.strip_prefix(b"\\")?;
    if escaped.starts_with(b"\\") {
        return Some((b'\\', 2));
    }
    let digits = escaped.get(..3).filter(|digits| digits.iter().all(|b| (b'0'..=b'7').contains(b)))?;
    Some((u8::from_str_radix(std::str::from_utf8(digits).ok()?, 8).ok()?, 4))
}

/// A text with what a Decode reads in it decoded.
struct Reading {
    bytes: Vec<u8>,
    /// Where each of bytes starts in the text, and last the text's length.
    offsets: Vec<usize>,
}

/// A Part in a text, by the text's bytes from start to before end.
struct Found {
    start: usize,
    end: usize,
    /// As Part's.
    left_out: bool,
}

impl Reading {
    fn new(text: &[u8], decode: Decode) -> Reading {
        let mut reading = Reading { bytes: vec![], offsets: vec![] };
        let mut at = 0;
        while at < text.len() {
            let (byte, length) = decode(&text[at..]).unwrap_or((text[at], 1));
            reading.bytes.push(byte);
            reading.offsets.push(at);
            at += length;
        }
        reading.offsets.push(at);
        reading
    }

    /// Every place part is to be hidden at.
    fn find(&self, part: &Part) -> Vec<Found> {
        let starts = 0..(self.bytes.len() + 1).saturating_sub(part.text.len());
        let places = starts.filter(|&start| self.bytes[start..].starts_with(&part.text) && self.stands_at(part, start));
        let found = places.map(|start| {
            let mut end = start + part.text.len();
            // git ends a URL with a slash of its own, and quotes it.
            if !part.left_out && self.bytes[end..].starts_with(b"/'") {
                end += 1;
            }
            Found { start: self.offsets[start], end: self.offsets[end], left_out: part.left_out }
        });
        found.collect()
    }

    /// Whether part, whose text is at start, is after what it is hidden after, and no piece of a longer word.
    fn stands_at(&self, part: &Part, start: usize) -> bool {
        let (before, rest) = self.bytes.split_at(start);
        let (text, after) = rest.split_at(part.text.len());
        let one_word = |left: Option<&u8>, right: Option<&u8>| {
            left.is_some_and(u8::is_ascii_alphanumeric) && right.is_some_and(u8::is_ascii_alphanumeric)
        };
        let after_its_words = part.after.is_empty() || part.after.iter().any(|w| before.ends_with(w.as_bytes()));
        after_its_words && !one_word(before.last(), text.first()) && !one_word(text.last(), after.first())
    }
}

#[cfg(test)]
mod tests;
