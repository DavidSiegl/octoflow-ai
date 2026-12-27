//! A role's journal, `<role>.events.jsonl` in its run directory: what its agents did, for the app to show and replay
//! (the format is design-03-run-socket.md's, in `.scratch/herdr-gui-decoupling/`). The orchestrator alone appends
//! to it; every client reads the file. One JSON object a line: first `{"journal": PROTOCOL}`, then each event with
//! `seq` (1 up, per file, no gaps), `at` (RFC 3339, to the second) and `kind`, then the kind's own fields:
//!
//! | kind | fields |
//! |---|---|
//! | `session` | `session`, `harness`, `resumed` |
//! | `prompt` | `text`, `from` (`orchestrator` or `human`) |
//! | `update` | `update`: ACP's `session/update` `params.update`, verbatim |
//! | `permission` | `request` (Journal::permission's number), `toolCall`, `options`, verbatim from ACP |
//! | `answered` | `request`, `option` (an optionId, or `cancelled`), `by` (`human` or `stop`) |
//! | `turn_end` | `stopReason`: ACP's, or `usage_limit` for a prompt answered with a limit's error, after which the agent goes on |
//! | `waiting` | `why` (crate::agents::Waiting::name): the run waits on the human's message, until the next `prompt`, `wait_ended` or `exited` |
//! | `wait_ended` | none: the turn the run waited in is over (crate::agents::Agents::end_human_wait) |
//! | `exited` | `error`, absent when the agent's process ended without one |
//!
//! A file holds every session its role ran, in order; a client replays the current one, from its last `session` line.
//! A crash or a failed write can cut the last line anywhere, inside a character as well, so every reader decodes the
//! file lossily (text here, crate::serve's ProjectRuns::read for the app) and passes over a line that does not read;
//! the next line appended starts on a line of its own (Lines::cut).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::error::OrchestratorError;
use crate::timestamp::{epoch_seconds, iso_utc};

/// The version of the journal's lines and of the run socket's messages, one number for both: raised by a change an
/// older reader would get wrong (a field renamed or removed, a meaning changed), not by a field or kind added, which
/// every reader skips.
pub const PROTOCOL: u64 = 1;

/// A role's journal's current session, as replay reads it.
#[derive(Debug, PartialEq)]
pub struct Replay {
    /// The `seq` of the current session's `session` line; None when the journal has none yet.
    pub session_start: Option<u64>,
    /// The current session's events after the one replay was given, oldest first, each the object its line holds.
    pub events: Vec<Value>,
}

/// The current session of the journal whose text is text, from its last `session` line on (from its first event
/// when it has none), each event of it whose `seq` is above after: what a client that has seen the session up to
/// after still has to show. A line that is not a JSON object with a `seq` is passed over, as a line cut short by a
/// crash is; an empty text, a journal not yet begun, has no events. Errors: the journal's version, from its first
/// line (None for a first line that names none), when it is not PROTOCOL.
pub fn replay(text: &str, after: u64) -> Result<Replay, Option<u64>> {
    let (mut session_start, mut events) = (None, vec![]);
    if text.is_empty() {
        return Ok(Replay { session_start, events });
    }
    let mut lines = text.lines();
    let version = lines.next().and_then(|l| serde_json::from_str::<Value>(l).ok()).and_then(|h| h["journal"].as_u64());
    if version != Some(PROTOCOL) {
        return Err(version);
    }
    for line in lines {
        let Ok(event) = serde_json::from_str::<Value>(line) else { continue };
        let Some(seq) = event.get("seq").and_then(Value::as_u64) else { continue };
        if event.get("kind").and_then(Value::as_str) == Some("session") {
            session_start = Some(seq);
            events.clear();
        }
        if seq > after {
            events.push(event);
        }
    }
    Ok(Replay { session_start, events })
}

/// What a role's agent asks of the human now, as its journal's current session says (asks).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Asks {
    /// Each permission the agent asked for that is still unanswered, oldest first.
    pub permissions: Vec<OpenPermission>,
    /// Why the run waits on the human's message to the agent (the `waiting` line's `why`,
    /// crate::agents::Waiting::name); None when it does not.
    pub waiting: Option<String>,
    /// What the agent last said to the human before it began to wait (`waiting`), verbatim: the text of its
    /// `agent_message_chunk` updates, joined in order, sent after the session's last `tool_call` or `tool_call_update`
    /// update or `prompt` line (its thinking, `agent_thought_chunk`, is no part of it), and cut to its last
    /// MESSAGE_CHARS characters when longer (`message_cut`). None when the agent said nothing visible then, and
    /// whenever `waiting` is None: never an empty string.
    pub message: Option<String>,
    /// Whether `message` is only the end of what the agent said, because that was longer than MESSAGE_CHARS.
    pub message_cut: bool,
}

/// The most characters (Unicode scalar values) of the agent's last message that Asks::message keeps.
const MESSAGE_CHARS: usize = 2000;

impl Asks {
    /// Whether the agent asks nothing.
    pub fn is_empty(&self) -> bool {
        self.permissions.is_empty() && self.waiting.is_none()
    }
}

/// A permission request of a journal's `permission` line that no line has ended yet.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OpenPermission {
    /// Its number, the line's `request`, which an answer names.
    pub request: u64,
    /// The title of the tool call it asks to run, its `toolCall`'s; None when the agent gave none.
    pub title: Option<String>,
    /// The options to answer it with, verbatim from ACP as the journal saved them (each an object with at least
    /// `optionId` and `name`); empty when the line has none.
    pub options: Vec<Value>,
}

/// What the agent of the journal whose text is text asks of the human now, from its current session (replay's): each
/// `permission` with no `answered` of its `request` after it (by the human or by a stop) and no `exited` since; and the
/// last `waiting` that no `prompt`, `wait_ended` or `exited` followed, with the message the agent sent before it
/// (Asks::message). A new `session` line ends what the session before asked, as
/// the agent it was asked by is gone. A line that does not read is passed over, as replay passes over it. The app's
/// conversation tells the open permissions and the wait the same way (permissionEnds and pendingWait,
/// ui/src/components/Conversation.tsx): the two must agree.
/// Errors: as replay's, the journal's version when it is not PROTOCOL.
pub fn asks(text: &str) -> Result<Asks, Option<u64>> {
    let mut asks = Asks::default();
    // What the agent's visible text says since its last tool call update or prompt.
    let mut said = String::new();
    for event in replay(text, 0)?.events {
        let request = event.get("request").and_then(Value::as_u64);
        match event.get("kind").and_then(Value::as_str) {
            Some("permission") => {
                let Some(request) = request else { continue };
                let title = event.pointer("/toolCall/title").and_then(Value::as_str).map(String::from);
                let options = event.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
                asks.permissions.push(OpenPermission { request, title, options });
            }
            Some("answered") => asks.permissions.retain(|p| Some(p.request) != request),
            Some("update") => match event.pointer("/update/sessionUpdate").and_then(Value::as_str) {
                Some("tool_call" | "tool_call_update") => said.clear(),
                Some("agent_message_chunk") => {
                    said.push_str(event.pointer("/update/content/text").and_then(Value::as_str).unwrap_or_default());
                }
                _ => {}
            },
            Some("waiting") => {
                asks.waiting = event.get("why").and_then(Value::as_str).map(String::from);
                (asks.message, asks.message_cut) = last_chars(&said);
            }
            Some("prompt") => {
                said.clear();
                asks.waiting = None;
                (asks.message, asks.message_cut) = (None, false);
            }
            Some("wait_ended") => {
                asks.waiting = None;
                (asks.message, asks.message_cut) = (None, false);
            }
            Some("exited") => asks = Asks::default(),
            _ => {}
        }
    }
    Ok(asks)
}

/// The last MESSAGE_CHARS characters of said, and whether it was longer; None for text with nothing but whitespace.
fn last_chars(said: &str) -> (Option<String>, bool) {
    if said.trim().is_empty() {
        return (None, false);
    }
    let count = said.chars().count();
    if count <= MESSAGE_CHARS {
        return (Some(said.to_string()), false);
    }
    let start = said.char_indices().nth(count - MESSAGE_CHARS).map_or(0, |(i, _)| i);
    (Some(said[start..].to_string()), true)
}

/// The text of the journal at path, each byte that is not UTF-8 replaced; empty when there is no such file. Errors:
/// the file cannot be read.
pub(super) fn text(path: &str) -> Result<String, OrchestratorError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(OrchestratorError(format!("cannot read {path}: {e}"))),
    }
}

/// The waits of crate::acp::waited_seconds (which says how each is measured) from `from` to `to`, in seconds since the
/// epoch, in the journal whose text is text. A line that does not read, or whose `at` is not a time, is passed over;
/// an empty text has no waits.
pub(super) fn waited_seconds_in(text: &str, from: i64, to: i64) -> i64 {
    let mut asked: Vec<(u64, i64)> = vec![];
    let mut waits: Vec<(i64, i64)> = vec![];
    // The `at` of the last line read.
    let mut last = from;
    for line in text.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else { continue };
        let Some(at) = event.get("at").and_then(Value::as_str).and_then(|at| epoch_seconds(at).ok()) else { continue };
        let request = event.get("request").and_then(Value::as_u64);
        match event.get("kind").and_then(Value::as_str) {
            Some("permission") => asked.extend(request.map(|r| (r, at))),
            Some("answered") => {
                if let Some(i) = asked.iter().position(|&(r, _)| Some(r) == request) {
                    waits.push((asked.swap_remove(i).1, at));
                }
            }
            Some("exited") => waits.extend(asked.drain(..).map(|(_, start)| (start, at))),
            Some("session") => waits.extend(asked.drain(..).map(|(_, start)| (start, last))),
            _ => {}
        }
        last = at;
    }
    waits.extend(asked.into_iter().map(|(_, start)| (start, to)));
    // The waits clipped to [from, to], then merged in order of their start, so that an overlap counts once.
    let mut clipped: Vec<(i64, i64)> =
        waits.into_iter().map(|(a, b)| (a.max(from), b.min(to))).filter(|(a, b)| a < b).collect();
    clipped.sort_unstable();
    let (mut total, mut covered) = (0, from);
    for (a, b) in clipped {
        let a = a.max(covered);
        if a < b {
            total += b - a;
            covered = b;
        }
    }
    total
}

/// A role's journal file, open for appending.
pub(super) struct Journal {
    lines: Mutex<Lines>,
}

/// The file and the numbers its next lines take.
struct Lines {
    file: File,
    /// The `seq` of the last line written; 0 before any event.
    seq: u64,
    /// The `request` of the last `permission` written; 0 before any.
    request: u64,
    /// True when the file may end inside a line, as one a crash or a failed write cut short: the next line is then
    /// written after a line end of its own.
    cut: bool,
}

impl Journal {
    /// The journal at path, begun with its first line where it does not exist or holds no whole line, as when a crash
    /// cut its first; otherwise continued: its next event takes the `seq` after the file's last, and its next
    /// permission the `request` after the file's last, as its lines that read have them, and starts on a line of its
    /// own after a last line a crash cut short. Errors: the file cannot be read, created or begun.
    pub(super) fn open(path: &str) -> Result<Journal, OrchestratorError> {
        let cannot = |what: &str, e: std::io::Error| OrchestratorError(format!("cannot {what} {path}: {e}"));
        let mut text = text(path)?;
        let mut file = OpenOptions::new().create(true).append(true).open(path).map_err(|e| cannot("open", e))?;
        // The first line is written before any other, so a file with no line end holds at most part of it.
        if !text.contains('\n') {
            if !text.is_empty() {
                text.clear();
                file.set_len(0).map_err(|e| cannot("write", e))?;
            }
            file.write_all(format!("{}\n", json!({"journal": PROTOCOL})).as_bytes()).map_err(|e| cannot("write", e))?;
        }
        let (mut seq, mut request) = (0, 0);
        for line in text.lines() {
            let Ok(event) = serde_json::from_str::<Value>(line) else { continue };
            seq = event.get("seq").and_then(Value::as_u64).unwrap_or(seq).max(seq);
            if event.get("kind").and_then(Value::as_str) == Some("permission") {
                request = event.get("request").and_then(Value::as_u64).unwrap_or(request).max(request);
            }
        }
        let cut = !text.is_empty() && !text.ends_with('\n');
        Ok(Journal { lines: Mutex::new(Lines { file, seq, request, cut }) })
    }

    /// Append an event of kind with fields, a JSON object's.
    pub(super) fn write(&self, kind: &str, fields: Value) {
        self.lines().append(kind, fields);
    }

    /// Append the agent's request for a permission, as ACP's `session/request_permission` params has it, and return
    /// the number the journal gives it.
    pub(super) fn permission(&self, params: &Value) -> u64 {
        let mut lines = self.lines();
        lines.request += 1;
        let request = lines.request;
        let field = |key: &str| params.get(key).cloned().unwrap_or(Value::Null);
        lines.append(
            "permission",
            json!({"request": request, "toolCall": field("toolCall"), "options": field("options")}),
        );
        request
    }

    /// The lines, whatever thread panicked holding them: every change to them is whole.
    fn lines(&self) -> std::sync::MutexGuard<'_, Lines> {
        self.lines.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Lines {
    fn append(&mut self, kind: &str, fields: Value) {
        self.seq += 1;
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut event = Map::new();
        event.insert("seq".to_string(), self.seq.into());
        event.insert("at".to_string(), iso_utc(i64::try_from(at).unwrap_or(i64::MAX)).into());
        event.insert("kind".to_string(), kind.into());
        if let Value::Object(fields) = fields {
            event.extend(fields);
        }
        // A line that cannot be written is lost to the app's view of the agent alone: the journal is what clients
        // show, never what the run decides by, so its failure does not stop the run. One write call a line, so that a
        // reader never sees half of one, unless the write fails partway; the next line then starts on its own.
        let start = if self.cut { "\n" } else { "" };
        self.cut = self.file.write_all(format!("{start}{}\n", Value::Object(event)).as_bytes()).is_err();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    /// A journal's text of the lines given as (seconds since the epoch, kind, the kind's fields), numbered in order.
    fn journal(lines: &[(i64, &str, Value)]) -> String {
        let mut text = format!("{}\n", json!({"journal": PROTOCOL}));
        for (i, (at, kind, fields)) in lines.iter().enumerate() {
            let mut event = json!({"seq": i + 1, "at": iso_utc(*at), "kind": kind});
            event.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
            text.push_str(&format!("{event}\n"));
        }
        text
    }

    #[test]
    fn waited_seconds_sums_each_permission_until_its_answer() {
        let text = journal(&[
            (100, "session", json!({"session": "s", "harness": "claude", "resumed": false})),
            (110, "permission", json!({"request": 1})),
            (150, "answered", json!({"request": 1, "option": "allow", "by": "human"})),
            (160, "permission", json!({"request": 2})),
            (163, "answered", json!({"request": 2, "option": "allow", "by": "human"})),
        ]);

        assert_eq!(waited_seconds_in(&text, 100, 200), 43);
    }

    #[test]
    fn waited_seconds_counts_overlapping_waits_once() {
        let text = journal(&[
            (110, "permission", json!({"request": 1})),
            (120, "permission", json!({"request": 2})),
            (130, "answered", json!({"request": 1, "option": "allow", "by": "human"})),
            (140, "answered", json!({"request": 2, "option": "allow", "by": "human"})),
        ]);

        assert_eq!(waited_seconds_in(&text, 100, 200), 30);
    }

    #[test]
    fn waited_seconds_counts_only_the_part_of_a_wait_between_from_and_to() {
        let text = journal(&[
            (90, "permission", json!({"request": 1})),
            (110, "answered", json!({"request": 1, "option": "allow", "by": "human"})),
            (190, "permission", json!({"request": 2})),
            (220, "answered", json!({"request": 2, "option": "allow", "by": "human"})),
        ]);

        assert_eq!(waited_seconds_in(&text, 100, 200), 20);
    }

    #[test]
    fn an_unanswered_permission_waits_until_its_session_ends_or_until_to() {
        let text = journal(&[
            (110, "permission", json!({"request": 1})),
            (120, "exited", json!({})),
            (130, "session", json!({"session": "t", "harness": "claude", "resumed": true})),
            (140, "permission", json!({"request": 2})),
        ]);

        assert_eq!(waited_seconds_in(&text, 100, 200), 10 + 60);
    }

    #[test]
    fn a_wait_cut_off_by_a_lost_orchestrator_ends_at_its_session_s_last_line() {
        // The orchestrator dies twice while the role's agent waits, and each resume starts it a new session; nothing
        // journals the old agent's end, as end_leftovers kills it without a line.
        let text = journal(&[
            (110, "permission", json!({"request": 1})),
            (115, "update", json!({"update": {}})),
            (3700, "session", json!({"session": "t", "harness": "claude", "resumed": true})),
            (3710, "permission", json!({"request": 2})),
            (3800, "session", json!({"session": "u", "harness": "claude", "resumed": true})),
        ]);

        assert_eq!(waited_seconds_in(&text, 100, 4000), 5);
    }

    #[test]
    fn waited_seconds_passes_over_a_line_that_does_not_read() {
        let mut text = journal(&[(110, "permission", json!({"request": 1}))]);
        text.push_str(
            "{\"seq\": 2, \"at\": \"not a time\", \"kind\": \"answered\", \"request\": 1}\n{\"seq\": 3, \"at\n",
        );
        text.push_str(&format!("{}\n", json!({"seq": 4, "at": iso_utc(115), "kind": "answered", "request": 1})));

        assert_eq!(waited_seconds_in(&text, 100, 200), 5);
        assert_eq!(waited_seconds_in("", 100, 200), 0);
    }

    /// The permission line of request, asking to run a tool titled title with the options allow and deny.
    fn asked(request: u64, title: &str) -> Value {
        json!({"request": request, "toolCall": {"toolCallId": "t", "title": title}, "options": [
            {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
            {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
        ]})
    }

    /// The requests of the permissions asks gives for text.
    fn open_requests(text: &str) -> Vec<u64> {
        asks(text).unwrap().permissions.iter().map(|p| p.request).collect()
    }

    #[test]
    fn an_unanswered_permission_is_asked_with_its_title_and_options() {
        let text = journal(&[
            (100, "session", json!({"session": "s", "harness": "claude", "resumed": false})),
            (110, "permission", asked(1, "rm -rf build")),
        ]);

        let asks = asks(&text).unwrap();

        assert_eq!(asks.waiting, None);
        assert_eq!(asks.permissions.len(), 1);
        let open = &asks.permissions[0];
        assert_eq!((open.request, open.title.as_deref()), (1, Some("rm -rf build")));
        let ids: Vec<_> = open.options.iter().map(|o| (o["optionId"].as_str(), o["name"].as_str())).collect();
        assert_eq!(ids, [(Some("allow"), Some("Allow")), (Some("deny"), Some("Deny"))]);
    }

    #[test]
    fn a_permission_answered_by_the_human_or_by_a_stop_is_no_longer_asked() {
        let by = |by: &str| {
            journal(&[
                (110, "permission", asked(1, "ls")),
                (120, "answered", json!({"request": 1, "option": "allow", "by": by})),
            ])
        };

        assert_eq!(open_requests(&by("human")), [0u64; 0]);
        assert_eq!(open_requests(&by("stop")), [0u64; 0]);
    }

    #[test]
    fn a_permission_of_an_agent_that_exited_or_of_a_session_before_is_no_longer_asked() {
        let exited = journal(&[(110, "permission", asked(1, "ls")), (120, "exited", json!({"error": "gone"}))]);
        let new_session = journal(&[
            (110, "permission", asked(1, "ls")),
            (120, "session", json!({"session": "t", "harness": "claude", "resumed": true})),
        ]);

        assert_eq!(asks(&exited).unwrap(), Asks::default());
        assert_eq!(asks(&new_session).unwrap(), Asks::default());
    }

    #[test]
    fn open_permissions_are_asked_oldest_first() {
        let text = journal(&[
            (110, "permission", asked(1, "ls")),
            (120, "permission", asked(2, "cat")),
            (130, "permission", asked(3, "rm")),
            (140, "answered", json!({"request": 2, "option": "deny", "by": "human"})),
        ]);

        assert_eq!(open_requests(&text), [1, 3]);
    }

    #[test]
    fn a_wait_lasts_until_a_prompt_the_end_of_its_turn_or_the_agent_s_exit() {
        let waits =
            journal(&[(110, "turn_end", json!({"stopReason": "end_turn"})), (111, "waiting", json!({"why": "idle"}))]);
        let prompted = journal(&[
            (111, "waiting", json!({"why": "idle"})),
            (120, "prompt", json!({"text": "go on", "from": "human"})),
        ]);
        let ended = journal(&[(111, "waiting", json!({"why": "idle"})), (120, "wait_ended", json!({}))]);
        let exited = journal(&[(111, "waiting", json!({"why": "interview"})), (120, "exited", json!({}))]);

        assert_eq!(asks(&waits).unwrap().waiting.as_deref(), Some("idle"));
        assert_eq!(asks(&prompted).unwrap(), Asks::default());
        assert_eq!(asks(&ended).unwrap(), Asks::default());
        assert_eq!(asks(&exited).unwrap(), Asks::default());
    }

    /// The `update` line of an agent's chunk of kind `sessionUpdate`, saying text.
    fn chunk(session_update: &str, text: &str) -> Value {
        json!({"update": {"sessionUpdate": session_update, "content": {"type": "text", "text": text}}})
    }

    fn idle() -> Value {
        json!({"why": "idle"})
    }

    #[test]
    fn a_wait_asks_the_text_the_agent_sent_after_its_last_tool_call() {
        let text = journal(&[
            (100, "session", json!({"session": "s", "harness": "claude", "resumed": false})),
            (110, "update", chunk("agent_message_chunk", "Before. ")),
            (111, "update", json!({"update": {"sessionUpdate": "tool_call", "toolCallId": "t"}})),
            (112, "update", chunk("agent_message_chunk", "Which ")),
            (113, "update", chunk("agent_message_chunk", "one?")),
            (114, "waiting", idle()),
        ]);

        let asks = asks(&text).unwrap();

        assert_eq!((asks.message.as_deref(), asks.message_cut), (Some("Which one?"), false));
    }

    #[test]
    fn a_tool_call_update_ends_the_text_before_it() {
        let text = journal(&[
            (110, "update", chunk("agent_message_chunk", "Before.")),
            (111, "update", json!({"update": {"sessionUpdate": "tool_call_update", "toolCallId": "t"}})),
            (112, "waiting", idle()),
        ]);

        assert_eq!(asks(&text).unwrap().message, None);
    }

    #[test]
    fn a_message_longer_than_the_limit_keeps_its_end_whole_characters_only() {
        let long = format!("start{}", "é".repeat(MESSAGE_CHARS));
        let exact = "é".repeat(MESSAGE_CHARS);
        let cut =
            asks(&journal(&[(110, "update", chunk("agent_message_chunk", &long)), (111, "waiting", idle())])).unwrap();
        let whole =
            asks(&journal(&[(110, "update", chunk("agent_message_chunk", &exact)), (111, "waiting", idle())])).unwrap();

        assert_eq!((cut.message.as_deref(), cut.message_cut), (Some(exact.as_str()), true));
        assert_eq!((whole.message.as_deref(), whole.message_cut), (Some(exact.as_str()), false));
    }

    #[test]
    fn a_wait_with_no_visible_text_has_no_message() {
        let silent = journal(&[(110, "waiting", idle())]);
        let blank = journal(&[(110, "update", chunk("agent_message_chunk", " \n")), (111, "waiting", idle())]);

        assert_eq!(asks(&silent).unwrap().message, None);
        assert_eq!(asks(&blank).unwrap().message, None);
    }

    #[test]
    fn the_agent_s_thinking_is_no_part_of_the_message() {
        let text = journal(&[
            (110, "update", chunk("agent_thought_chunk", "Hmm.")),
            (111, "update", chunk("agent_message_chunk", "Ready?")),
            (112, "waiting", idle()),
        ]);

        assert_eq!(asks(&text).unwrap().message.as_deref(), Some("Ready?"));
    }

    #[test]
    fn a_prompt_or_the_end_of_the_wait_clears_the_message_with_the_wait() {
        let said = (110, "update", chunk("agent_message_chunk", "Ready?"));
        let prompted = journal(&[
            said.clone(),
            (111, "waiting", idle()),
            (112, "prompt", json!({"text": "yes", "from": "human"})),
        ]);
        let ended = journal(&[said.clone(), (111, "waiting", idle()), (112, "wait_ended", json!({}))]);
        let waits_again = journal(&[
            said,
            (111, "waiting", idle()),
            (112, "prompt", json!({"text": "yes", "from": "human"})),
            (113, "waiting", idle()),
        ]);

        assert_eq!(asks(&prompted).unwrap(), Asks::default());
        assert_eq!(asks(&ended).unwrap(), Asks::default());
        assert_eq!(asks(&waits_again).unwrap().message, None);
    }

    #[test]
    fn a_last_line_a_crash_cut_short_is_passed_over_and_another_version_refused() {
        let mut text = journal(&[(110, "permission", asked(1, "ls"))]);
        text.push_str("{\"seq\": 2, \"at\": \"2026-11-30T00:00:00Z\", \"kind\": \"answ");

        assert_eq!(open_requests(&text), [1]);
        assert_eq!(asks(""), Ok(Asks::default()));
        assert_eq!(asks("{\"journal\": 2}\n"), Err(Some(2)));
    }

    #[test]
    fn a_journal_whose_last_line_a_crash_cut_mid_character_is_continued_on_a_line_of_its_own() {
        let tmp = TempDir::new();
        let path = format!("{}/build.events.jsonl", tmp.path());
        let mut cut =
            b"{\"journal\":1}\n{\"seq\":1,\"at\":\"2026-11-25T12:00:00Z\",\"kind\":\"permission\",\"request\":4}\n"
                .to_vec();
        cut.extend(b"{\"seq\":2,\"kind\":\"update\",\"text\":\"\xe2\x80");
        std::fs::write(&path, &cut).unwrap();

        let journal = Journal::open(&path).expect("a cut journal is continued");
        journal.write("turn_end", json!({"stopReason": "end_turn"}));
        assert_eq!(journal.permission(&json!({})), 5);

        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(&cut), "the lines already there stay as they were");
        let added: Vec<Value> = String::from_utf8(bytes[cut.len()..].to_vec())
            .expect("what open and write add is UTF-8")
            .lines()
            .skip(1)
            .map(|line| serde_json::from_str(line).expect("each added line reads alone"))
            .collect();
        assert_eq!(bytes[cut.len()], b'\n', "the cut line is ended before anything is added");
        let kinds: Vec<_> = added.iter().map(|e| (e["seq"].as_u64(), e["kind"].as_str())).collect();
        assert_eq!(kinds, [(Some(2), Some("turn_end")), (Some(3), Some("permission"))]);
    }

    #[test]
    fn a_journal_whose_first_line_a_crash_cut_is_begun_again() {
        let tmp = TempDir::new();
        let path = format!("{}/build.events.jsonl", tmp.path());
        std::fs::write(&path, b"{\"jour").unwrap();

        let journal = Journal::open(&path).expect("a journal cut in its first line is begun again");
        journal.write("turn_end", json!({"stopReason": "end_turn"}));

        let replay = replay(&std::fs::read_to_string(&path).unwrap(), 0).expect("the journal names its version");
        let kinds: Vec<_> = replay.events.iter().map(|e| (e["seq"].as_u64(), e["kind"].as_str())).collect();
        assert_eq!(kinds, [(Some(1), Some("turn_end"))]);
    }

    #[test]
    fn the_line_after_a_write_that_failed_starts_on_a_line_of_its_own() {
        let tmp = TempDir::new();
        let path = format!("{}/build.events.jsonl", tmp.path());
        // /dev/full refuses every write, as a full disk refuses the rest of a line it took part of.
        let full = OpenOptions::new().append(true).open("/dev/full").unwrap();
        let mut lines = Lines { file: full, seq: 0, request: 0, cut: false };
        lines.append("turn_end", json!({}));
        std::fs::write(&path, "{\"journal\":1}\n{\"seq\":1,\"at").unwrap();
        lines.file = OpenOptions::new().append(true).open(&path).unwrap();

        lines.append("exited", json!({}));

        let text = std::fs::read_to_string(&path).unwrap();
        let kinds: Vec<_> = replay(&text, 0).unwrap().events.iter().map(|e| e["seq"].as_u64()).collect();
        assert_eq!(kinds, [Some(2)], "{text}");
    }

    #[test]
    fn a_journal_that_cannot_be_read_is_an_error_not_a_new_file() {
        let tmp = TempDir::new();

        let refused = Journal::open(&tmp.path()).err().expect("a directory is no journal");

        assert!(refused.0.starts_with(&format!("cannot read {}: ", tmp.path())), "{}", refused.0);
    }
}
