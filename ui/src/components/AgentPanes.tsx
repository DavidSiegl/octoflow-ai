import { type FormEvent, useEffect, useState } from "react";
import { type AgentInput, type AgentRef, type Api, HttpError, type Project, type RunRecord } from "../api";
import { useHeldWhileScrolledUp, useSettledRecord } from "../hooks";
import { nextRead, shownAgent } from "../runs";
import { Conversation } from "./Conversation";
import { Failure } from "./Failure";
import { ReadProblem } from "./ReadProblem";
import { Tabs } from "./Tabs";

/** How often the shown agent's terminal is read again, in milliseconds. */
export const AGENT_POLL_MS = 2000;

/** The lines of an agent's terminal shown. */
export const AGENT_LINES = 200;

/** The keys the section offers as buttons, as herdr names them, with their labels. */
const KEYS: [string, string][] = [
  ["esc", "Esc"],
  ["enter", "Enter"],
  ["up", "↑"],
  ["down", "↓"],
  ["ctrl+c", "Ctrl+C"],
];

interface Props {
  api: Api;
  project: Project;
  record: RunRecord;
  /** The role of the agent chosen, null for none (shownAgent says which is shown); onChoose is called with the role of
   * the tab the user chooses. */
  chosen: string | null;
  onChoose: (role: string) => void;
  /** Whether the section is on show, rather than mounted in a hidden panel (as RunDetail's Agents tab is while its
   * files, or another project's tab, are shown): nothing is read while it is false, and the shown agent is read again
   * once it is true. */
  visible: boolean;
}

/** The run's agents, a tab each (Tabs). Its panel holds, for a run in herdr, what the chosen one's pane shows, read
 * again as nextRead says while visible, and a box and keys to type into it, as into its herdr pane, while a read since
 * it was shown says it is still there (useAgentText's present); for a run over ACP, its conversation (Conversation). */
export function AgentPanes({ api, project, record, chosen, onChoose, visible }: Props) {
  const { agents } = record;
  const shown = shownAgent(record, chosen);
  if (!shown) {
    return (
      <section className="agents" aria-label="agents">
        <p className="empty">No agent has started yet.</p>
      </section>
    );
  }
  const tabs = agents.map((a) => ({ key: a.role, label: a.role, title: `${a.name} (${a.kind})` }));
  return (
    // The section names the agents; the tablist inside it, named again, would be heard twice.
    // data-agent-tabs is what focusChosenAgent (hooks.ts) finds the agents' tabs by.
    <section className="agents" aria-label="agents" data-agent-tabs>
      {/* Only the shown agent's panel holds its pane, so that only it is read; keyed by the agent, so another one
       * starts from nothing read and nothing typed. */}
      <Tabs
        tabs={tabs}
        chosen={shown.role}
        onChoose={onChoose}
        panel={(role) =>
          role !== shown.role ? null : record.backend === "acp" ? (
            <Conversation key={shown.name} api={api} project={project} record={record} role={shown.role} visible={visible} />
          ) : (
            <AgentPane key={shown.name} api={api} project={project} record={record} agent={shown} visible={visible} />
          )
        }
      />
    </section>
  );
}

/** What record's run's agent shows in its pane, read while visible, and the input to it while a read since the pane
 * was last shown says the agent is still there. */
function AgentPane({ api, project, record, agent, visible }: { api: Api; project: Project; record: RunRecord; agent: AgentRef; visible: boolean }) {
  const { text, problem, readAgain, present, refresh } = useAgentText(api, project, record, agent.role, visible);
  const [draft, setDraft] = useState("");
  // True while the draft is being sent: it can be neither sent again nor changed until the send settles, so that one
  // Enter sends it once and success clears what was sent.
  const [sending, setSending] = useState(false);
  // Why the last send or key press failed; null while one is under way and once one succeeds, so that each failure
  // mounts its Failure anew, to be said and to take the focus.
  const [sendProblem, setSendProblem] = useState<string | null>(null);
  // Each read replaces the window of lines whole, so while the reader is scrolled up it would slide what they read.
  const { ref: screen, shown: screenText, held, toEnd } = useHeldWhileScrolledUp<HTMLPreElement, string | null>(text);

  const type = (input: AgentInput) => {
    setSendProblem(null);
    return api.typeInto(project, record.id, agent.role, input).then(
      () => {
        // As a terminal does on input: the reader is to see what it brings, also if they had scrolled up.
        toEnd();
        refresh();
        return true;
      },
      (error: Error) => {
        setSendProblem(error.message);
        return false;
      },
    );
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (draft.trim() && !sending) {
      setSending(true);
      void type({ text: draft }).then((sent) => {
        setSending(false);
        if (sent) {
          setDraft("");
        }
      });
    }
  };

  return (
    <div className="agent output">
      {problem && <ReadProblem problem={problem} readAgain={readAgain} />}
      <pre ref={screen} aria-label={`what the ${agent.role} agent shows`}>
        {screenText ?? (present === false ? "No output to show." : "Reading…")}
      </pre>
      {/* Mounted, empty, while nothing is held, so that a screen reader announces the text when it comes. */}
      <p className="notice" role="status">
        {held && "Held while you are scrolled up: scroll to the end for newer output."}
      </p>
      <form onSubmit={submit}>
        <input
          aria-label={`Message to the ${agent.role} agent`}
          value={draft}
          readOnly={sending}
          disabled={!present}
          onChange={(event) => setDraft(event.target.value)}
          placeholder="Type to the agent, as in its pane"
        />
        <button type="submit" disabled={!draft.trim() || sending || !present}>
          Send
        </button>
        {KEYS.map(([key, label]) => (
          <button
            key={key}
            type="button"
            aria-label={`press ${key}`}
            disabled={!present}
            onClick={() => void type({ keys: [key] })}
          >
            {label}
          </button>
        ))}
      </form>
      {sendProblem && <Failure>{sendProblem}</Failure>}
    </div>
  );
}

/** The last AGENT_LINES lines of what record's run's agent of role shows, read now and again as nextRead says while
 * visible, one read at a time; nothing is read while it is not, and what was read stays. A 404 means the agent has
 * exited, or never was; reading on would only have the server spawn herdr to say so again. text keeps the last read
 * that succeeded, and problem says why the last one failed, null once one succeeds or the user asks to read again;
 * readAgain clears the problem and reads again at once while nextRead offered that after the last read and no read has
 * started since, and is null otherwise. present is whether the agent is there to type to: true once a read since the
 * pane was last shown succeeded, false once one answered 404, and null before either, since the agent may have exited
 * while the pane was hidden; a read failing otherwise leaves it as it was. refresh reads again at once. */
function useAgentText(api: Api, project: Project, record: RunRecord, role: string, visible: boolean) {
  const [text, setText] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [present, setPresent] = useState<boolean | null>(null);
  // What nextRead said after the last read, null while a read is under way that it has not yet said it of, and before
  // the first. "stop" and "offer" mean nothing reads on: a new record of the run, even a heartbeat's, starts a read.
  const [after, setAfter] = useState<"poll" | "offer" | "stop" | null>(null);
  const settled = useSettledRecord(record, after === "stop" || after === "offer");
  const [reads, setReads] = useState(0);
  useEffect(() => {
    if (!visible) {
      return;
    }
    let current = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = () => {
      api.agentText(project, settled.id, role, AGENT_LINES).then(
        (next) => {
          if (current) {
            setText(next);
            setProblem(null);
            setPresent(true);
            const then = nextRead(settled, null);
            setAfter(then);
            if (then === "poll") {
              timer = setTimeout(read, AGENT_POLL_MS);
            }
          }
        },
        (error: Error) => {
          if (current) {
            setProblem(error.message);
            if (error instanceof HttpError && error.status === 404) {
              setPresent(false);
            }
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
  // Unconfirms present as the pane is hidden: in an effect of its own, since the reading effect's cleanup also runs at
  // each refresh and change of the run's record (useSettledRecord), which keep it.
  useEffect(() => {
    if (visible) {
      return () => setPresent((before) => (before ? null : before));
    }
  }, [visible]);
  const refresh = () => setReads((n) => n + 1);
  const readAgain = () => {
    setProblem(null);
    refresh();
  };
  return { text, problem, readAgain: after === "offer" ? readAgain : null, present, refresh };
}
