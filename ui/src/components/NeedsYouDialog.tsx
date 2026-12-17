import { useLayoutEffect, useRef, useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { type Api, HttpError } from "../api";
import { useAttachments } from "../attachments";
import { keepDraft, keptDraft } from "../drafts";
import { useTypingFocus } from "../hooks";
import { placedId, type PlacedAsk } from "../runs";
import { MessageBox } from "./Conversation";
import { Dialog, useOpenDialogs } from "./Dialog";
import { Failure } from "./Failure";

interface Props {
  api: Api;
  /** What the open projects' runs ask of the user now, oldest first. */
  asks: PlacedAsk[];
  /** Called with an ask whose Open run is clicked: show its run's detail with its agent's tab chosen. The dialog has
   * already closed itself when it is called, so a render the caller forces then (flushSync) leaves the window no
   * longer inert. */
  onOpenRun: (placed: PlacedAsk) => void;
}

/** How an answer from the dialog went, for as long as NeedsYouDialog's doc says it is kept: under way, done with (said,
 * a sentence, says what was sent, or, on a 409, that the agent no longer waits for it), or refused for another reason
 * (problem). */
type Answer = { state: "sending" } | { state: "taken"; said: string } | { state: "failed"; problem: string };

/** The dialog that asks the user for what a run waits on, over whatever the window shows: one ask of asks at a time,
 * "k of N" with more, answered in place (a permission's options, a message box) or, for a wait it cannot answer, only
 * told; Open run (onOpenRun) and Later (Escape too) close it.
 *
 * It opens for an ask neither it nor the user's view (inView) has shown, unless another dialog is open or the user is
 * typing in a field, and then once neither holds, showing that ask; an ask shown, then, opens it no more while it
 * stands, but stays among the N for when another opens it. An ask in view is left out. While open it shows the same ask until that one leaves asks, then the oldest
 * left, and closes when none is. An ask answered here shows how the answer went until the run's record drops it; a 409
 * (Api.answerPermission, Api.messageAgent) ends it too, saying the agent no longer waits for it. Once an answer has
 * ended so, the focus goes to Later, unless the user has put it elsewhere meanwhile, as the options or the message box
 * that held it are gone. An answer refused for another reason leaves them to answer again, and says why as a `Failure`
 * while its ask is shown: once the dialog shows another, or closes, the refusal goes, as does one that comes meanwhile,
 * so that the ask, shown again, is unanswered and a screen reader does not announce the refusal a second time.
 * A message request shows the text the agent last sent before it waited (Ask.said), as Markdown above the message
 * box; one cut (Ask.saidCut) starts with "…" and says so, with a Read in run button that does what Open run does.
 * A message typed here, its text and the files attached to it (useAttachments), is kept, by ask, while the ask stands,
 * and its text on this computer too (keepDraft) across restarts until it is sent; its files are not kept across a
 * restart. All the dialog holds of an ask goes once it leaves asks, its kept text too, so that a later ask with the
 * same id, such as a role's next wait for a message, is a new one. An ask that leaves while the app is closed cannot
 * be told from one that stands, so a message kept for it stays kept, and shows for a later ask with its id. */
export function NeedsYouDialog({ api, asks, onOpenRun }: Props) {
  // The asks of asks that have been shown, in the dialog or in view, by placedId: they open it no more.
  const [counted, setCounted] = useState<ReadonlySet<string>>(new Set());
  const [open, setOpen] = useState(false);
  // The ask shown, by placedId; null before one is.
  const [current, setCurrent] = useState<string | null>(null);
  const [answers, setAnswers] = useState<ReadonlyMap<string, Answer>>(new Map());
  // The messages typed for asks, by placedId, and those kept on this computer for the asks that have stood since the
  // dialog mounted; an ask with no entry has neither.
  const [drafts, setDrafts] = useState<ReadonlyMap<string, string>>(new Map());
  const dialogsOpen = useOpenDialogs();
  const typing = useTypingFocus();
  const later = useRef<HTMLButtonElement>(null);

  const listed = asks.filter((placed) => !placed.inView);
  const unseen = listed.filter((placed) => !counted.has(placedId(placed)));
  const opening = !open && unseen.length > 0 && dialogsOpen === 0 && !typing;
  const shown = opening ? unseen[0] : open ? (listed.find((placed) => placedId(placed) === current) ?? listed[0]) : undefined;
  // Adjusted as it renders, not in an effect, so that the render that opens it is the one that shows it.
  if (open !== (shown !== undefined)) {
    setOpen(shown !== undefined);
  }
  const standing = new Set(asks.map(placedId));
  const nowCounted = asks.filter((placed) => counted.has(placedId(placed)) || placed.inView || shown !== undefined).map(placedId);
  if (nowCounted.length !== counted.size || nowCounted.some((id) => !counted.has(id))) {
    setCounted(new Set(nowCounted));
  }
  // What is kept of an answer: the component's doc.
  const shownId = shown && placedId(shown);
  const kept = ([id, answer]: [string, Answer]) => standing.has(id) && (answer.state !== "failed" || id === shownId);
  if (![...answers].every(kept)) {
    setAnswers(new Map([...answers].filter(kept)));
  }
  // A message ask with nothing typed for it yet takes what was kept for it, whether it is shown or not, so that the
  // kept message goes as the ask leaves, answered here or in its agent's tab.
  const left = [...drafts.keys()].filter((id) => !standing.has(id));
  const restored = asks.flatMap((placed) => {
    const id = placedId(placed);
    const kept = placed.ask.kind === "message" && !drafts.has(id) ? keptDraft({ kind: "answer", ask: id }) : "";
    return kept === "" ? [] : [[id, kept] as const];
  });
  if (left.length > 0 || restored.length > 0) {
    for (const id of left) {
      keepDraft({ kind: "answer", ask: id }, "");
    }
    setDrafts(new Map([...[...drafts].filter(([id]) => standing.has(id)), ...restored]));
  }
  if (shown && placedId(shown) !== current) {
    setCurrent(placedId(shown));
  }
  // The files attached to the message typed for the ask shown, kept by ask as its draft is.
  const attachments = useAttachments(
    (file) => (shown ? api.attach(shown.project, shown.ask.record.id, shown.ask.role ?? "", file) : Promise.reject(new Error("no ask is shown"))),
    shownId,
    standing,
  );
  const shownTaken = shown !== undefined && answers.get(placedId(shown))?.state === "taken";
  // Later is mounted before the answer is taken, so its autoFocus, which covers an ask shown already taken, does not
  // apply when the options or the message box holding the focus unmount. The focus is on <body> then, or already
  // since sending disabled the option clicked; anywhere else, the user has put it there. A layout effect, so that the
  // focus moves in the commit that unmounts them, not some time after it.
  useLayoutEffect(() => {
    if (shownTaken && document.activeElement === document.body) {
      later.current?.focus();
    }
  }, [shownTaken]);
  if (!shown) {
    return null;
  }

  const id = placedId(shown);
  const { ask, project } = shown;
  const answer = answers.get(id);
  const role = ask.role ?? "";
  const agent = ask.role ? `The ${ask.role} agent` : "The agent";
  // Sends what sending sends, said once taken. The reply settles the answer only while it is still this send's (the
  // very object it set): once the ask leaves asks its answer goes with it, and a later ask with its id is a new one.
  const send = (sending: Promise<void>, said: string) => {
    const pending: Answer = { state: "sending" };
    setAnswers((before) => new Map(before).set(id, pending));
    const settle = (to: Answer) => setAnswers((before) => (before.get(id) === pending ? new Map(before).set(id, to) : before));
    sending.then(
      () => settle({ state: "taken", said }),
      (error: Error) =>
        settle(
          error instanceof HttpError && error.status === 409
            ? { state: "taken", said: `${agent} no longer waits for ${ask.kind === "message" ? "a message" : "this answer"}.` }
            : { state: "failed", problem: error.message },
        ),
    );
  };
  const close = () => setOpen(false);
  const openRun = () => {
    close();
    onOpenRun(shown);
  };
  const title = `Run ${ask.record.key} needs you`;
  const sending = answer?.state === "sending";
  const taken = answer?.state === "taken";
  return (
    <Dialog key={id} title={title} project={project} className="needs-you" onEscape={close}>
      <p className="task">{ask.record.task}</p>
      {listed.length > 1 && (
        <p className="count">
          {listed.indexOf(shown) + 1} of {listed.length}
        </p>
      )}
      {ask.kind === "permission" && (
        <div className="permission">
          <p>
            {agent} asks to run <strong>{ask.title ?? "a tool"}</strong>
          </p>
          {!taken && (
            <div className="options">
              {ask.options.map((option) => (
                <button
                  key={option.optionId}
                  type="button"
                  disabled={sending}
                  onClick={() =>
                    send(api.answerPermission(project, ask.record.id, role, ask.request, option.optionId), `${agent} has your answer: ${option.name}.`)
                  }
                >
                  {option.name}
                </button>
              ))}
            </div>
          )}
        </div>
      )}
      {ask.kind === "message" && ask.said !== null && (
        <>
          <div className="agent-said markdown" tabIndex={0} role="region" aria-label="The agent's message">
            <Markdown remarkPlugins={[remarkGfm]} skipHtml>
              {ask.saidCut ? `…${ask.said}` : ask.said}
            </Markdown>
          </div>
          {ask.saidCut && (
            <p className="agent-said-cut">
              Shortened. Read the whole message in the run. <button type="button" onClick={openRun}>Read in run</button>
            </p>
          )}
        </>
      )}
      {ask.kind === "message" && !taken && (
        <MessageBox
          role={role}
          why={ask.why}
          draft={drafts.get(id) ?? ""}
          sending={sending}
          autoFocus
          attachments={attachments}
          onDraft={(text) => {
            setDrafts((before) => new Map(before).set(id, text));
            keepDraft({ kind: "answer", ask: id }, text);
          }}
          onSend={(text) => {
            if (!sending) {
              const sent = api.messageAgent(project, ask.record.id, role, text, attachments.paths);
              sent.then(
                () => keepDraft({ kind: "answer", ask: id }, ""),
                () => {},
              );
              send(sent, `${agent} has your message.`);
            }
          }}
        />
      )}
      {ask.kind === "waiting" && (
        <p>
          {ask.reason === "blocked"
            ? `${agent} is blocked${ask.detail ? ` and asks: ${ask.detail}` : " and waits for your answer"}.`
            : `${agent} is interviewing you and waits for your answer.`}{" "}
          Answer it in the agent's tab of the run.
        </p>
      )}
      {/* Mounted, empty, until an answer is taken, so that a screen reader announces it. */}
      <p className="answered" role="status">
        {answer?.state === "taken" ? answer.said : ""}
      </p>
      {answer?.state === "failed" && <Failure>{answer.problem}</Failure>}
      <footer>
        <button type="button" onClick={openRun}>
          Open run
        </button>
        <button ref={later} type="button" onClick={close} autoFocus={ask.kind !== "message" || taken}>
          Later
        </button>
      </footer>
    </Dialog>
  );
}
