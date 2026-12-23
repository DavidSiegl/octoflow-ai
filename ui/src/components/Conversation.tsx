import {
  type ClipboardEvent,
  type DragEvent,
  type FormEvent,
  type KeyboardEvent,
  memo,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { AcpPermissionOption, AcpPlanEntry, AcpToolCall, AgentEvent, Api, Project, RunRecord } from "../api";
import { type Attachments, attachedFiles, useAttachments } from "../attachments";
import { inComposition } from "../composition";
import { keepDraft, keptDraft } from "../drafts";
import { useFollowEnd, useSettledRecord } from "../hooks";
import { nextRead } from "../runs";
import { AGENT_POLL_MS } from "./AgentPanes";
import { AttachmentChips } from "./Attachments";
import { Failure } from "./Failure";
import { ReadProblem } from "./ReadProblem";

/** What the conversation shows for the events of a session, in the order they came: chunks of one kind that follow
 * each other are one item, and a tool call's updates change the item its tool_call made. A turn has one plan, its
 * newest: each later plan of the turn takes the place of the one before, and a chunk the agent says after it continues
 * the item before it, so that the plan sits after what it interrupted. A turn starts at a `prompt`, or at a prompt a
 * reopened session replays, and ends at a `turn_end`, an `exited` or a new `session`. */
type Item =
  | { kind: "session"; key: string; harness: string; resumed: boolean }
  | { kind: "prompt"; key: string; text: string; from: "orchestrator" | "human" }
  | { kind: "text"; key: string; text: string }
  | { kind: "thought"; key: string; text: string }
  | { kind: "tool"; key: string; call: AcpToolCall }
  | PlanItem
  | { kind: "permission"; key: string; request: number; call: AcpToolCall | null; options: AcpPermissionOption[] }
  | { kind: "turn_end"; key: string; stopReason: string | null }
  | { kind: "exited"; key: string; error: string | null };

/** An agent's plan; pinned is true while the turn it came in, one a `prompt` started, is under way, when it shows above
 * the conversation rather than in it. A reopened session's replayed history has no `prompt` (engine/src/acp.rs,
 * AcpAgents::launch journals the session before the agent replays it), so its plans are never pinned. */
type PlanItem = { kind: "plan"; key: string; entries: AcpPlanEntry[]; pinned: boolean };

/** What the message box says the agent waits for, by the journal's `waiting` why. */
const WAITING_FOR: Record<string, string> = {
  interview: "The agent is waiting for your answer.",
  blocked: "The agent is blocked and waits for your answer to its question.",
  idle: "The agent is idle without writing its file. Tell it how to go on.",
};

interface Props {
  api: Api;
  project: Project;
  record: RunRecord;
  role: string;
  /** Whether the conversation is on show, rather than mounted in a hidden panel: nothing is read while it is false,
   * and it is read on from what it holds once it is true. */
  visible: boolean;
}

/** The current session of record's run's agent of role over ACP, read again as nextRead says while visible: what the
 * agent says and thinks (thoughts collapsed), its tool calls with their status, its permission requests with a button
 * per option, its plan (pinned above the conversation while its turn is under way, then a collapsed item in it), and,
 * while the run waits on the human's message to it, a box to send one. Nothing can be answered while the run is not
 * running, nor, once the conversation is shown again, until a read says whether it still can be. */
export function Conversation({ api, project, record, role, visible }: Props) {
  const run = record.id;
  const { start, events, answerable, problem, readAgain, refresh } = useConversation(api, project, record, role, visible);
  // Why the last message or permission answer was refused; null while one is under way and once one is taken, so that
  // each refusal mounts its Failure anew, to be said and to take the focus.
  const [sendProblem, setSendProblem] = useState<string | null>(null);
  // The permission requests, by their journal number (unique within the journal), answered from here and not refused:
  // their buttons stay disabled until the journal ends it (permissionEnds), so that one request gets one answer.
  const [answering, setAnswering] = useState<ReadonlySet<number>>(new Set());
  // The message being typed to the agent, not yet sent, and the session it was typed in, by its start: kept here, so
  // that it outlives the box, which shows only while the run waits and is answerable, and in storage (keepDraft), so
  // that it outlives the app. A session it was not typed in starts with what storage kept for that session, if any.
  const [message, setMessage] = useState<{ start: number | null; text: string }>({ start: null, text: "" });
  if (start !== null && message.start !== start) {
    setMessage({ start, text: keptDraft({ kind: "message", project, run, role, start }) });
  }
  const draft = message.start === start ? message.text : "";
  const changeDraft = (text: string) => {
    setMessage({ start, text });
    if (start !== null) {
      keepDraft({ kind: "message", project, run, role, start }, text);
    }
  };
  // The files attached to the message, kept as its text is: through a refused send, and until a new session.
  const attachments = useAttachments((file) => api.attach(project, run, role, file), start);
  // True while a message is being sent: it can be neither sent again nor changed until the send settles.
  const [sending, setSending] = useState(false);
  const { ref: list } = useFollowEnd<HTMLOListElement>(events, start);

  // Derived once per change of events, which grows by a chunk per token the agent says: a long session holds tens of
  // thousands, too many to walk again at each keystroke in the message box.
  const { ends, waiting, shown, pinned, sent } = useMemo(() => {
    const shown = items(events);
    return {
      ends: permissionEnds(events),
      waiting: pendingWait(events),
      shown,
      pinned: shown.find((item): item is PlanItem => item.kind === "plan" && item.pinned),
      sent: humanMessages(shown),
    };
  }, [events]);
  // A run that died mid-turn journaled no turn_end, so its turn's plan is left in place once the run cannot go on.
  const plan = answerable === false ? undefined : pinned;
  // Walks every item, so it too is left out of a keystroke's render. While answerable is unconfirmed it says what it
  // said before the conversation was hidden, so that a screen reader does not say the same ask again at each showing.
  const asked = useMemo(() => askedOfYou(shown, ends, waiting, answerable !== false), [shown, ends, waiting, answerable]);
  const settle = useCallback(
    (sent: Promise<void>) => {
      setSendProblem(null);
      return sent.then(
        () => {
          refresh();
          return true;
        },
        (error: Error) => {
          setSendProblem(error.message);
          refresh();
          return false;
        },
      );
    },
    [refresh],
  );
  const answer = useCallback(
    (request: number, option: string) => {
      setAnswering((before) => new Set(before).add(request));
      void settle(api.answerPermission(project, run, role, request, option)).then((sent) => {
        if (!sent) {
          setAnswering((before) => new Set([...before].filter((r) => r !== request)));
        }
      });
    },
    [api, project, run, role, settle],
  );
  const sendMessage = (text: string) => {
    if (sending) {
      return;
    }
    setSending(true);
    void settle(api.messageAgent(project, run, role, text, attachments.paths)).then((taken) => {
      setSending(false);
      if (taken) {
        changeDraft("");
        attachments.clear();
      }
    });
  };

  return (
    <div className="agent conversation output">
      {problem && <ReadProblem problem={problem} readAgain={readAgain} />}
      {answerable === false && events.length > 0 && (
        <p className="note">The run is not running, so its agents cannot be answered here.</p>
      )}
      {/* Mounted, empty, while the agent asks nothing, so that a screen reader announces what it asks as it comes. */}
      <p className="visually-hidden" role="status">
        {asked}
      </p>
      {plan && (
        <section className="plan pinned" aria-label={`the ${role} agent's plan`}>
          <p className="title">Plan</p>
          <PlanEntries entries={plan.entries} />
        </section>
      )}
      <ol ref={list} aria-label={`what the ${role} agent did`}>
        {shown.map(
          (item) =>
            item !== plan && (
              <li key={item.key} className={`item ${item.kind}`}>
                <ItemView
                  item={item}
                  end={item.kind === "permission" ? ends.get(item.request) : undefined}
                  answerable={answerable === true && !(item.kind === "permission" && answering.has(item.request))}
                  onAnswer={answer}
                />
              </li>
            ),
        )}
      </ol>
      {waiting && answerable === true && (
        <MessageBox
          role={role}
          why={waiting}
          draft={draft}
          earlier={sent}
          sending={sending}
          attachments={attachments}
          onDraft={changeDraft}
          onSend={sendMessage}
        />
      )}
      {sendProblem && <Failure>{sendProblem}</Failure>}
    </div>
  );
}

/** One item of the conversation. end is a permission's, once it ended (see permissionEnds); answerable is whether its
 * options can be clicked while it is open. It renders again only when one of these changes, so that a keystroke in the
 * message box renders none of a long session's items: onAnswer must keep its identity across renders. */
const ItemView = memo(function ItemView({
  item,
  end,
  answerable,
  onAnswer,
}: {
  item: Item;
  end: PermissionEnd | undefined;
  answerable: boolean;
  onAnswer: (request: number, option: string) => void;
}) {
  switch (item.kind) {
    case "session":
      return (
        <p className="session">
          {item.resumed ? "Resumed its session" : "Started a session"} in {item.harness}
        </p>
      );
    case "prompt": {
      // A human's message names its attachments by their paths after its text; they show as the files' names.
      const { text, names } = item.from === "human" ? attachedFiles(item.text) : { text: item.text, names: [] };
      return (
        <div className={`prompt from-${item.from}`}>
          <span className="who">{item.from === "human" ? "You" : "octoflow"}</span>
          {text && <p>{text}</p>}
          {names.length > 0 && (
            <ul className="attached" aria-label="Files you attached">
              {names.map((name, i) => (
                <li key={i}>{name}</li>
              ))}
            </ul>
          )}
        </div>
      );
    }
    case "text":
      return <p className="said">{item.text}</p>;
    case "thought":
      return (
        <details className="thought">
          <summary>Thinking</summary>
          <p>{item.text}</p>
        </details>
      );
    case "tool":
      return <ToolCall call={item.call} />;
    case "plan":
      return (
        <details className="plan">
          <summary>Plan</summary>
          <PlanEntries entries={item.entries} />
        </details>
      );
    case "permission": {
      return (
        <div className="permission" role="group" aria-label={`permission ${item.request}`}>
          <p>
            The agent asks to run <strong>{item.call?.title ?? "a tool"}</strong>
          </p>
          {end ? (
            <p className="answered">{endedLine(end, item.options)}</p>
          ) : (
            <div className="options">
              {item.options.map((o) => (
                <button
                  key={o.optionId}
                  type="button"
                  disabled={!answerable}
                  onClick={() => onAnswer(item.request, o.optionId)}
                >
                  {o.name}
                </button>
              ))}
            </div>
          )}
        </div>
      );
    }
    case "turn_end":
      return <p className="turn-end">{item.stopReason === "end_turn" ? "Done" : item.stopReason ? `Stopped: ${item.stopReason}` : "Stopped"}</p>;
    case "exited":
      return <p className="exited problem">{exitedLine(item.error)}</p>;
  }
});

/** The line telling that the agent's session ended: error is why it failed, null when it exited without one. */
function exitedLine(error: string | null): string {
  return error ? `The agent failed: ${error}` : "The agent exited";
}

/** The line telling how a permission whose options were options ended. */
function endedLine(end: PermissionEnd, options: AcpPermissionOption[]): string {
  switch (end.by) {
    case "exit":
      return "Not answered: the agent exited";
    case "stop":
      return "Cancelled when the run stopped";
    case "human":
      return `Answered: ${options.find((o) => o.optionId === end.option)?.name ?? end.option}`;
  }
}

/** What the conversation, its items shown and its permissions' ends by request (permissionEnds), asks of the human
 * now, for a screen reader: while answerable, the last permission request still open, else what the message box says
 * while the agent waits on a message (waiting, pendingWait's why); else the agent's exit, when that is the last item;
 * else "". */
function askedOfYou(shown: Item[], ends: Map<number, PermissionEnd>, waiting: string | null, answerable: boolean): string {
  if (answerable) {
    const asking = shown.filter((item) => item.kind === "permission" && !ends.has(item.request)).at(-1);
    if (asking?.kind === "permission") {
      return `The agent asks to run ${asking.call?.title ?? "a tool"}.`;
    }
    if (waiting) {
      return WAITING_FOR[waiting] ?? WAITING_FOR.interview ?? "";
    }
  }
  const last = shown.at(-1);
  return last?.kind === "exited" ? exitedLine(last.error) : "";
}

/** A tool call's title and status. */
function ToolCall({ call }: { call: AcpToolCall }) {
  const status = call.status ?? "pending";
  return (
    <p className={`tool status-${status}`}>
      <span className="title">{call.title ?? call.toolCallId}</span> <span className="status">{status.replace("_", " ")}</span>
    </p>
  );
}

/** A plan's entries, each with its status; a plan the agent sent empty says so. */
function PlanEntries({ entries }: { entries: AcpPlanEntry[] }) {
  if (entries.length === 0) {
    return <p className="empty">No entries</p>;
  }
  return (
    <ul className="plan-entries">
      {entries.map((entry, i) => (
        // Keyed by place: entries have no id, and a plan replaces them all at once.
        <li key={i} className={`status-${entry.status}`}>
          <span className="content">{entry.content}</span>{" "}
          <span className="status">{entry.status.replace("_", " ")}</span>
        </li>
      ))}
    </ul>
  );
}

/** The box for the human's message to the agent of role, draft with attachments, while the run waits on it for why (a
 * WAITING_FOR key): onDraft gets each change to the text, and onSend gets the text to send, asked by Send or by Enter
 * (Shift+Enter adds a line), only when it can be: it has text or files, it is not being sent, and none of its files is
 * uploading or failed (Attachments.unsettled). Files go with it by Attach…, a drop on the box or an image pasted into
 * it, each shown as a chip (AttachmentChips); a text paste of LONG_PASTE_BYTES or more becomes a file too
 * (Attachments.takePaste), whose Undo, until the next change to the text, puts the text back where it was pasted, with
 * the caret after it. While sending, the message can be neither changed nor sent. With autoFocus, the box takes the
 * focus as it mounts.
 *
 * earlier is what the human sent the agent before, oldest first. While the draft is empty, ArrowUp shows the newest of
 * it in the box, and each further ArrowUp the one before; ArrowDown goes back towards the newest, and past it to the
 * empty box. A message so recalled is not the draft until it is edited, which ends the recall: then, or as it is sent,
 * onDraft gets it. */
export function MessageBox({
  role,
  why,
  draft,
  earlier = [],
  sending,
  attachments,
  autoFocus = false,
  onDraft,
  onSend,
}: {
  role: string;
  why: string;
  draft: string;
  earlier?: string[];
  sending: boolean;
  attachments: Attachments;
  autoFocus?: boolean;
  onDraft: (draft: string) => void;
  onSend: (text: string) => void;
}) {
  const keys = useId();
  // The index in earlier of the message recalled, null while none is: counted from the oldest, so that a message
  // sent meanwhile, which earlier gains at its end, leaves the one recalled in the box.
  const [at, setAt] = useState<number | null>(null);
  const recalled = at !== null && draft === "" ? earlier[at] : undefined;
  const text = recalled ?? draft;
  const chooser = useRef<HTMLInputElement>(null);
  const textarea = useRef<HTMLTextAreaElement>(null);
  // Where the caret goes once the text an Undo put back is in the box, null when no Undo is under way.
  const caret = useRef<number | null>(null);
  useLayoutEffect(() => {
    if (caret.current !== null && textarea.current) {
      textarea.current.focus();
      textarea.current.setSelectionRange(caret.current, caret.current);
      caret.current = null;
    }
  }, [text]);
  const canSend = (text.trim() !== "" || attachments.chips.length > 0) && !sending && !attachments.unsettled;
  const send = () => {
    if (recalled !== undefined) {
      setAt(null);
      onDraft(recalled);
    }
    onSend(text);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (canSend) {
      send();
    }
  };
  // An edit ends a recall: the text edited, recalled or typed, is the draft from then on.
  const edit = (next: string) => {
    setAt(null);
    attachments.edited();
    onDraft(next);
  };
  // An Undo's offsets are into the text the box showed at the paste, a recalled message's too; every change to that
  // text since, an edit or a recall step, has ended the Undo.
  const undo = (id: number) => {
    const paste = attachments.undo(id);
    if (paste) {
      caret.current = paste.start + paste.text.length;
      edit(text.slice(0, paste.start) + paste.text + text.slice(paste.end));
    }
  };
  // Enter is Send's key, so it never adds a line, even while Send is disabled; an Enter of an input method's
  // composition picks the composed text instead. ArrowUp and ArrowDown recall while the draft is empty and the caret
  // is on the box's first line or last line respectively, and move the caret as ever otherwise, so that the caret can
  // reach every line of a recalled message of several.
  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (inComposition(event.nativeEvent) || event.shiftKey) {
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      if (canSend) {
        send();
      }
    } else if ((event.key === "ArrowUp" || event.key === "ArrowDown") && !(event.altKey || event.ctrlKey || event.metaKey) && draft === "" && !sending) {
      const { selectionStart, selectionEnd } = event.currentTarget;
      const now = recalled === undefined ? null : at;
      const next =
        event.key === "ArrowUp"
          ? !text.slice(0, selectionStart).includes("\n") && recallBack(now, earlier.length)
          : !text.slice(selectionEnd).includes("\n") && recallForward(now, earlier.length);
      if (next !== false) {
        event.preventDefault();
        // The box's text changes, so a long paste's Undo, by offsets into the text it replaces, ends as at an edit.
        attachments.edited();
        setAt(next);
      }
    }
  };
  // A paste of images attaches them, and so does a long one of text; any other paste is the textarea's.
  const paste = (event: ClipboardEvent<HTMLTextAreaElement>) => {
    if (sending) {
      return;
    }
    const images = Array.from(event.clipboardData.files).filter((f) => f.type.startsWith("image/"));
    if (images.length > 0) {
      event.preventDefault();
      attachments.add(images);
      return;
    }
    const { selectionStart: start, selectionEnd: end } = event.currentTarget;
    // With its line ends as a textarea's value holds them (LF only, whatever the clipboard had: the HTML standard's
    // "API value"), so that its size is what the box would hold, and Undo's offsets match the box's text.
    const text = event.clipboardData.getData("text/plain").replace(/\r\n?/g, "\n");
    if (attachments.takePaste({ text, start, end })) {
      event.preventDefault();
    }
  };
  // A drag of files attaches them; any other drag, as of text into the textarea, keeps its default.
  const ofFiles = (event: DragEvent) => Array.from(event.dataTransfer.types).includes("Files");
  const take = {
    onDragOver: (event: DragEvent) => {
      if (ofFiles(event)) {
        event.preventDefault();
      }
    },
    onDrop: (event: DragEvent) => {
      if (!ofFiles(event)) {
        return;
      }
      event.preventDefault();
      if (!sending) {
        attachments.add(Array.from(event.dataTransfer.files));
      }
    },
  };
  return (
    <form className="message" onSubmit={submit} {...take}>
      <p>{WAITING_FOR[why] ?? WAITING_FOR.interview}</p>
      <AttachmentChips attachments={attachments} disabled={sending} onUndo={undo} />
      <textarea
        aria-label={`Message to the ${role} agent`}
        aria-describedby={keys}
        ref={textarea}
        value={text}
        readOnly={sending}
        autoFocus={autoFocus}
        onChange={(event) => edit(event.target.value)}
        onKeyDown={onKeyDown}
        onPaste={paste}
      />
      <div className="send">
        <input
          ref={chooser}
          type="file"
          multiple
          hidden
          aria-label="Files to attach"
          onChange={(event) => {
            attachments.add(Array.from(event.target.files ?? []));
            // So that the same file can be chosen again after its chip was removed.
            event.target.value = "";
          }}
        />
        <button type="button" className="attach" disabled={sending} onClick={() => chooser.current?.click()}>
          Attach…
        </button>
        <span id={keys} className="keys">
          Enter to send, Shift+Enter for a new line
        </span>
        <button type="submit" disabled={!canSend}>
          Send
        </button>
      </div>
    </form>
  );
}

/** Where ArrowUp moves a recall that is at now (an index in n earlier messages, null for none recalled): the one
 * before it, or the newest when none is recalled; false where there is none to move to. */
function recallBack(now: number | null, n: number): number | false {
  const next = now === null ? n - 1 : now - 1;
  return next >= 0 ? next : false;
}

/** Where ArrowDown moves a recall that is at now, as recallBack: the next newer message, or none recalled (null) past
 * the newest; false while none is recalled. */
function recallForward(now: number | null, n: number): number | null | false {
  if (now === null) {
    return false;
  }
  return now + 1 < n ? now + 1 : null;
}

/** The conversation's items for events, a session's (see Item). */
function items(events: AgentEvent[]): Item[] {
  const out: Item[] = [];
  const tools = new Map<string, { kind: "tool"; key: string; call: AcpToolCall }>();
  const last = () => out[out.length - 1];
  // The plan of the turn under way; null before the turn's first plan, and between turns.
  let plan: PlanItem | null = null;
  // Whether the turn under way is one a `prompt` started, whose plans are pinned.
  let live = false;
  const nextTurn = (prompted: boolean) => {
    if (plan) {
      plan.pinned = false;
      plan = null;
    }
    live = prompted;
  };
  for (const e of events) {
    const key = String(e.seq);
    switch (e.kind) {
      case "session":
        nextTurn(false);
        out.push({ kind: "session", key, harness: e.harness, resumed: e.resumed });
        break;
      case "prompt":
        nextTurn(true);
        out.push({ kind: "prompt", key, text: e.text, from: e.from });
        break;
      case "permission":
        out.push({ kind: "permission", key, request: e.request, call: e.toolCall, options: e.options ?? [] });
        break;
      case "turn_end":
        nextTurn(false);
        out.push({ kind: "turn_end", key, stopReason: e.stopReason });
        break;
      case "exited":
        nextTurn(false);
        out.push({ kind: "exited", key, error: e.error ?? null });
        break;
      case "update": {
        const u = e.update;
        if (u.sessionUpdate === "tool_call" || u.sessionUpdate === "tool_call_update") {
          const call = u as AcpToolCall;
          const known = tools.get(call.toolCallId);
          if (known) {
            known.call = { ...known.call, ...defined(call) };
          } else {
            const item = { kind: "tool" as const, key, call: { ...call } };
            tools.set(call.toolCallId, item);
            out.push(item);
          }
          break;
        }
        if (u.sessionUpdate === "plan") {
          const entries = planEntries(u);
          if (entries) {
            if (plan) {
              out.splice(out.indexOf(plan), 1);
            }
            plan = { kind: "plan", key, entries, pinned: live };
            out.push(plan);
          }
          break;
        }
        const chunk = chunkKind(u.sessionUpdate);
        if (!chunk || !("content" in u) || typeof u.content.text !== "string") {
          break;
        }
        if (chunk === "prompt") {
          // A reopened session's history, as the agent replays it: the prompts it was sent, each starting a turn.
          const before = last();
          if (before?.kind === "prompt") {
            before.text += u.content.text;
          } else {
            nextTurn(false);
            out.push({ kind: "prompt", key, text: u.content.text, from: "orchestrator" });
          }
          break;
        }
        const before = last() === plan ? out[out.length - 2] : last();
        if (before?.kind === chunk) {
          before.text += u.content.text;
        } else {
          out.push({ kind: chunk, key, text: u.content.text });
        }
        break;
      }
    }
  }
  return out;
}

/** What the human sent the agent, from the conversation's items, oldest first: the prompts from the human, not those
 * of the orchestrator nor those a reopened session replays. */
function humanMessages(shown: Item[]): string[] {
  return shown.flatMap((item) => (item.kind === "prompt" && item.from === "human" ? [item.text] : []));
}

/** The entries of plan update u, null when it holds no list of them. An entry without a string content is dropped, and
 * one without a status ACP knows is pending: the journal passes on what the agent sent, and ACP's schema is not
 * checked on the way. */
function planEntries(u: object): AcpPlanEntry[] | null {
  const { entries } = u as { entries?: unknown };
  if (!Array.isArray(entries)) {
    return null;
  }
  return entries.flatMap((entry: unknown) => {
    const { content, status } = (typeof entry === "object" && entry !== null ? entry : {}) as Record<string, unknown>;
    if (typeof content !== "string") {
      return [];
    }
    return [{ content, status: status === "in_progress" || status === "completed" ? status : "pending" }];
  });
}

/** The item a chunk of sessionUpdate adds to: the agent's text, its thought, or a prompt it replays; null for an
 * update that is no chunk. */
function chunkKind(sessionUpdate: string): "text" | "thought" | "prompt" | null {
  switch (sessionUpdate) {
    case "agent_message_chunk":
      return "text";
    case "agent_thought_chunk":
      return "thought";
    case "user_message_chunk":
      return "prompt";
    default:
      return null;
  }
}

/** call without its undefined and null fields: what a tool_call_update changes. */
function defined(call: AcpToolCall): Partial<AcpToolCall> {
  return Object.fromEntries(Object.entries(call).filter(([, v]) => v !== undefined && v !== null));
}

/** How a permission request ended: answered by the human with option, or cancelled by a stop (the journal's
 * `answered`, its by and option); or closed unanswered as the agent it was asked by is gone ("exit": an `exited`, or a
 * new `session`). An `answered` journaled after the exit, as a later stop's can be, does not change "exit". */
type PermissionEnd = { by: "human" | "stop"; option: string } | { by: "exit" };

/** How each permission request of events has ended, by its request; a request with no entry is open, and can be
 * answered. A request ends at the first `answered` of it, or, unanswered, at the next `exited` or `session` line. The
 * server tells a run record's open permissions the same way (`asks` in engine/src/acp/journal.rs): the two must agree.
 * A conversation's events are one session's, so a `session` line ends nothing there; it is honoured anyway so that the
 * rule stays `asks`'s whatever events hold. */
function permissionEnds(events: AgentEvent[]): Map<number, PermissionEnd> {
  const ends = new Map<number, PermissionEnd>();
  const open = new Set<number>();
  for (const e of events) {
    if (e.kind === "permission") {
      open.add(e.request);
    } else if (e.kind === "answered" && open.delete(e.request)) {
      ends.set(e.request, { by: e.by, option: e.option });
    } else if (e.kind === "exited" || e.kind === "session") {
      for (const request of open) {
        ends.set(request, { by: "exit" });
      }
      open.clear();
    }
  }
  return ends;
}

/** Why the run waits on the human's message to the agent, from the session's events: the last `waiting` that no
 * `prompt`, `wait_ended` or `exited` followed; null when it does not wait. The server tells a run record's asks the same way
 * (`asks` in engine/src/acp/journal.rs): the two must agree. */
function pendingWait(events: AgentEvent[]): string | null {
  let why: string | null = null;
  for (const e of events) {
    if (e.kind === "waiting") {
      why = e.why;
    } else if (e.kind === "prompt" || e.kind === "wait_ended" || e.kind === "exited") {
      why = null;
    }
  }
  return why;
}

/** The current session of the events of record's run's agent of role, read now and again as nextRead says while
 * visible, one read at a time, nothing while it is not, each asking only for the events after the last one held; a
 * session that started since replaces them all. start is the session's start, as the server numbers it, null before
 * the first read. answerable is the last read's, false before the first; null when the last read said true but
 * none has landed since the conversation was last shown, since what it held may have been answered meanwhile. problem
 * says why the last read failed, null once one succeeds or the user asks to read again. refresh reads again at once;
 * it is one function for as long as the hook is mounted. readAgain clears the problem and reads again at once while
 * nextRead offered that after the last read and no read has started since, and is null otherwise. */
function useConversation(api: Api, project: Project, record: RunRecord, role: string, visible: boolean) {
  const [events, setEvents] = useState<AgentEvent[]>([]);
  const [start, setStart] = useState<number | null>(null);
  const [answerable, setAnswerable] = useState<boolean | null>(false);
  const [problem, setProblem] = useState<string | null>(null);
  // What nextRead said after the last read, null while a read is under way that it has not yet said it of, and before
  // the first. "stop" and "offer" mean nothing reads on: a new record of the run, even a heartbeat's, starts a read.
  const [after, setAfter] = useState<"poll" | "offer" | "stop" | null>(null);
  const settled = useSettledRecord(record, after === "stop" || after === "offer");
  const [reads, setReads] = useState(0);
  // What the reads so far hold: the session's start and its last event's seq, which the next read goes on from.
  const held = useRef<{ start: number | null; seq: number }>({ start: null, seq: 0 });
  useEffect(() => {
    if (!visible) {
      return;
    }
    let current = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = () => {
      api.agentEvents(project, settled.id, role, held.current.seq).then(
        (next) => {
          if (!current) {
            return;
          }
          const fresh = next.session_start !== held.current.start;
          const last = next.events[next.events.length - 1];
          held.current = { start: next.session_start, seq: last ? last.seq : held.current.seq };
          if (fresh || next.events.length > 0) {
            setEvents((before) => (fresh ? next.events : [...before, ...next.events]));
          }
          setStart(next.session_start);
          setAnswerable(next.answerable);
          setProblem(null);
          const then = nextRead(settled, null);
          setAfter(then);
          if (then === "poll") {
            timer = setTimeout(read, AGENT_POLL_MS);
          }
        },
        (error: Error) => {
          if (current) {
            setProblem(error.message);
            const then = nextRead(settled, error);
            setAfter(then);
            if (then === "poll") {
              timer = setTimeout(read, AGENT_POLL_MS);
            }
          }
        },
      );
    };
    read();
    return () => {
      current = false;
      clearTimeout(timer);
      // What nextRead said was of the read this effect made; the next effect reads at once.
      setAfter(null);
    };
  }, [api, project, settled, role, reads, visible]);
  // Unconfirms answerable as the conversation is hidden: in an effect of its own, since the reading effect's cleanup
  // also runs at each refresh and change of the run's record (useSettledRecord), which keep it.
  useEffect(() => {
    if (visible) {
      return () => setAnswerable((before) => (before ? null : before));
    }
  }, [visible]);
  const refresh = useCallback(() => setReads((n) => n + 1), []);
  const readAgain = () => {
    setProblem(null);
    refresh();
  };
  return { start, events, answerable, problem, readAgain: after === "offer" ? readAgain : null, refresh };
}
