import { useState } from "react";
import { type Api, HttpError, type Project } from "../api";
import { useTypingFocus } from "../hooks";
import type { Ask } from "../runs";
import { MessageBox } from "./Conversation";
import { Dialog, useOpenDialogs } from "./Dialog";

/** An ask (runAsks) of a run in an open project's tab. */
export interface PlacedAsk {
  ask: Ask;
  project: Project;
  /** The key of the project's tab (tabKey). */
  tab: string;
}

interface Props {
  api: Api;
  /** What the open projects' runs ask of the user now, oldest first, leaving out what the user is looking at: the
   * conversation that answers it in place. */
  asks: PlacedAsk[];
  /** Called with an ask whose Open run is clicked: show its run's detail with its agent's tab chosen. */
  onOpenRun: (placed: PlacedAsk) => void;
}

/** How an answer from the dialog went, until its ask leaves the list: under way, taken (said says what was sent, or
 * that another answer came first), or refused for another reason (problem). */
type Answer = { state: "sending" } | { state: "taken"; said: string } | { state: "failed"; problem: string };

/** The dialog that asks the user for what a run waits on, over whatever the window shows: one ask of asks at a time,
 * "k of N" with more, answered in place (a permission's options, a message box) or, for a wait it cannot answer, only
 * told; Open run (onOpenRun) and Later (Escape too) close it.
 *
 * It opens for an ask it has not shown before, unless another dialog is open or the user is typing in a field, and
 * then once neither holds, showing that ask; an ask it has shown, then, opens it no more while the app runs, but stays
 * among the N for when another opens it. While open it shows the same ask until that one leaves asks, then the oldest
 * left, and closes when none is. An ask answered here shows how the answer went until the run's record drops it; an
 * answer that another one beat (409, as from the conversation) shows "Already answered". A message typed here is
 * kept, by ask, while the app runs. */
export function NeedsYouDialog({ api, asks, onOpenRun }: Props) {
  // The asks the dialog has counted among the N while open, by idOf: they open it no more.
  const [counted, setCounted] = useState<ReadonlySet<string>>(new Set());
  const [open, setOpen] = useState(false);
  // The ask shown, by idOf; null before one is.
  const [current, setCurrent] = useState<string | null>(null);
  const [answers, setAnswers] = useState<ReadonlyMap<string, Answer>>(new Map());
  const [drafts, setDrafts] = useState<ReadonlyMap<string, string>>(new Map());
  const dialogsOpen = useOpenDialogs();
  const typing = useTypingFocus();

  const uncounted = asks.filter((placed) => !counted.has(idOf(placed)));
  const opening = !open && uncounted.length > 0 && dialogsOpen === 0 && !typing;
  const shown = opening ? uncounted[0] : open ? (asks.find((placed) => idOf(placed) === current) ?? asks[0]) : undefined;
  // Adjusted as it renders, not in an effect, so that the render that opens it is the one that shows it.
  if (open !== (shown !== undefined)) {
    setOpen(shown !== undefined);
  }
  if (shown && uncounted.length > 0) {
    setCounted(new Set([...counted, ...uncounted.map(idOf)]));
  }
  if (shown && idOf(shown) !== current) {
    setCurrent(idOf(shown));
  }
  if (!shown) {
    return null;
  }

  const id = idOf(shown);
  const { ask, project } = shown;
  const answer = answers.get(id);
  const settle = (to: Answer) => setAnswers((before) => new Map(before).set(id, to));
  // Sends what sending sends, said once taken, and calls taken then.
  const send = (sending: Promise<void>, said: string, taken?: () => void) => {
    settle({ state: "sending" });
    sending.then(
      () => {
        settle({ state: "taken", said });
        taken?.();
      },
      (error: Error) =>
        settle(
          error instanceof HttpError && error.status === 409
            ? { state: "taken", said: "Already answered" }
            : { state: "failed", problem: error.message },
        ),
    );
  };
  const close = () => setOpen(false);
  const role = ask.role ?? "";
  const agent = ask.role ? `The ${ask.role} agent` : "The agent";
  const title = `Run ${ask.record.key} needs you`;
  const sending = answer?.state === "sending";
  const taken = answer?.state === "taken";
  return (
    <Dialog key={id} label={title} title={title} project={project} className="needs-you" onEscape={close}>
      <p className="task">{ask.record.task}</p>
      {asks.length > 1 && (
        <p className="count">
          {asks.indexOf(shown) + 1} of {asks.length}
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
                    send(api.answerPermission(project, ask.record.id, role, ask.request, option.optionId), `Answered: ${option.name}`)
                  }
                >
                  {option.name}
                </button>
              ))}
            </div>
          )}
        </div>
      )}
      {ask.kind === "message" &&
        (taken ? (
          <p>{agent}</p>
        ) : (
          <MessageBox
            role={role}
            why={ask.why}
            draft={drafts.get(id) ?? ""}
            sending={sending}
            autoFocus
            onDraft={(text) => setDrafts((before) => new Map(before).set(id, text))}
            onSend={() => {
              const text = drafts.get(id) ?? "";
              if (text.trim() && !sending) {
                send(api.messageAgent(project, ask.record.id, role, text), "Sent", () =>
                  setDrafts((before) => new Map(before).set(id, "")),
                );
              }
            }}
          />
        ))}
      {ask.kind === "waiting" && (
        <p>
          {ask.reason === "blocked"
            ? `${agent} is blocked${ask.detail ? ` and asks: ${ask.detail}` : " and waits for your answer"}.`
            : `${agent} is interviewing you and waits for your answer.`}{" "}
          Answer it in the agent's tab of the run.
        </p>
      )}
      {/* Mounted, empty, until an answer goes, so that a screen reader announces how it went. */}
      <p className={answer?.state === "failed" ? "problem" : "answered"} role="status">
        {answer?.state === "taken" ? answer.said : answer?.state === "failed" ? answer.problem : ""}
      </p>
      <footer>
        <button
          type="button"
          onClick={() => {
            close();
            onOpenRun(shown);
          }}
        >
          Open run
        </button>
        <button type="button" onClick={close} autoFocus={ask.kind !== "message" || taken}>
          Later
        </button>
      </footer>
    </Dialog>
  );
}

/** placed's id across the open projects: its tab's and its ask's. */
function idOf(placed: PlacedAsk): string {
  return `${placed.tab}\n${placed.ask.id}`;
}
