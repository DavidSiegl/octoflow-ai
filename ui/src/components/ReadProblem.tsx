import { Failure } from "./Failure";

/** Why the last read of an agent's pane or conversation (AgentPanes.tsx, Conversation.tsx) failed. While readAgain is
 * null, a plain line: the view reads again on its own, or reading again would not change the answer. While it is not,
 * a Failure, said by a screen reader, with a "Read again" button. A press calls readAgain and moves the focus to the
 * chosen agent's tab, so the focus stays in the view as the button goes. readAgain must clear the problem, so that a
 * read that fails again mounts a new Failure and a screen reader says it again. */
export function ReadProblem({ problem, readAgain }: { problem: string; readAgain: (() => void) | null }) {
  if (!readAgain) {
    return <p className="problem">{problem}</p>;
  }
  return (
    <Failure>
      {problem}{" "}
      <button
        type="button"
        onClick={(event) => {
          // data-agent-tabs marks AgentPanes' section; outside it (a view drawn alone), the focus falls to the page and
          // a failed read's Failure takes it.
          const tab = event.currentTarget.closest("[data-agent-tabs]")?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]');
          tab?.focus();
          readAgain();
        }}
      >
        Read again
      </button>
    </Failure>
  );
}
