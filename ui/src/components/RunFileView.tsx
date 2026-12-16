import { useEffect, useRef, useState, type ComponentProps, type ReactNode } from "react";
import Markdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import type { Api, Project, RunFile } from "../api";
import { useHeldWhileScrolledUp } from "../hooks";
import { isOrchestratorFile } from "../runs";
import { OutsideLink } from "./OutsideLink";

interface Props {
  api: Api;
  project: Project;
  run: string;
  file: RunFile;
  /** Whether the view is on screen, rather than mounted in a hidden panel (as RunDetail's files are while its Agents
   * tab, or another project's tab, is shown): nothing is fetched while it is false, and a version that came meanwhile,
   * or one whose fetch failed, is fetched once it is true. */
  visible: boolean;
}

type Loaded = { text: string } | { error: string } | null;

/** The least time, in milliseconds, between the starts of two reads of the same orchestrator's file
 * (isOrchestratorFile). Such a file, run.log or an agent's `.acp.log`, can grow by the second while it is on show;
 * read each time, its tail would be fetched and drawn anew every second. */
export const ORCHESTRATOR_FILE_REFETCH_MS = 5000;

/** The most lines of an orchestrator's file the view reads and shows: its last ones, as such a file can grow to several
 * MB. Serve's most for `/file`'s `lines`. Fewer arrive when they pass the engine's TAIL_MAX_BYTES, which the host cuts
 * them to at a line. */
export const ORCHESTRATOR_FILE_LINES = 2000;

/** A Markdown link in a handoff file, never an `<a href>` (OutsideLink says why): an absolute `https` link is an
 * OutsideLink; any other (relative, `file:`, `http:`, …) is its text, marked as a link the app does not follow. Either
 * shows its target as the tooltip, after the link's own title when it has one. */
function HandoffLink({ href, title, children }: ComponentProps<"a">) {
  const tooltip = [title, href].filter(Boolean).join(" — ");
  if (href && isHttps(href)) {
    return (
      <OutsideLink target={{ page: href }} title={tooltip}>
        {children}
      </OutsideLink>
    );
  }
  return (
    <span className="unfollowed-link" title={`${tooltip} (not opened: only an https link opens, outside the app)`}>
      {children}
    </span>
  );
}

/** Whether href is an absolute `https` URL. */
function isHttps(href: string) {
  try {
    return new URL(href).protocol === "https:";
  } catch {
    return false;
  }
}

/** A box, holding children, that scrolls sideways (`.scroll-box`) when they are wider than the pane, so a wide table
 * keeps its words whole and a long line of code stays one line. The box is a region named label that takes the focus,
 * so the arrow keys scroll it (axe's scrollable-region-focusable); a box narrow enough not to scroll is a Tab stop too,
 * where they do nothing, as telling the two apart would mean measuring every box as the pane resizes. */
function ScrollBox({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="scroll-box" role="region" aria-label={label} tabIndex={0}>
      {children}
    </div>
  );
}

/** A Markdown table in a ScrollBox named "Table", such as summary.md's Turns. */
function ScrollingTable({ children }: ComponentProps<"table">) {
  return (
    <ScrollBox label="Table">
      <table>{children}</table>
    </ScrollBox>
  );
}

/** A Markdown code block in a ScrollBox named "Code". */
function ScrollingCode({ children }: ComponentProps<"pre">) {
  return (
    <ScrollBox label="Code">
      <pre>{children}</pre>
    </ScrollBox>
  );
}

/** HandoffLink for links, ScrollingTable for tables, ScrollingCode for code blocks, and each heading two levels down,
 * capped at h6 (`#` as h3, `####` and below as h6), so a screen reader's heading outline puts the file's headings
 * under the run detail's own h2 (RunDetail). */
const COMPONENTS: Components = {
  a: HandoffLink,
  table: ScrollingTable,
  pre: ScrollingCode,
  h1: "h3",
  h2: "h4",
  h3: "h5",
  h4: "h6",
  h5: "h6",
};

/** A run's file rendered: a Markdown one (`.md`) as Markdown, its headings below the run detail's (COMPONENTS), raw
 * HTML in it dropped and its links never followed in the window (HandoffLink), any other as plain text; fetched again
 * whenever its mtime or its size changes (the mtime is in whole seconds, so a write within the second of the one read,
 * which can have caught the first partway, changes only the size), at once for a file for the human, for one of the
 * orchestrator's no sooner than ORCHESTRATOR_FILE_REFETCH_MS after the last fetch of it started; and only while
 * visible. Of an orchestrator's file only the end is fetched, at most its last ORCHESTRATOR_FILE_LINES lines, and the
 * view says so.
 * A version whose fetch failed (its error shown) is fetched again the next time visible turns true. A newer version
 * keeps the older text on show until it arrives, and of an orchestrator's file while the reader is scrolled up from its
 * end too (FileTail); another file shows as loading until it arrives. */
export function RunFileView({ api, project, run, file, visible }: Props) {
  // What was last fetched, keyed by the file it is of but not the version: a newer version of the file on show
  // replaces the text only once it arrives, so the panel neither flashes nor changes height, while another file
  // selected since shows as loading, never as the last one.
  const [loaded, setLoaded] = useState<{ key: string; content: Loaded }>({ key: "", content: null });
  // The key of the file asked for, any version.
  const wanted = JSON.stringify([project, run, file.name]);
  // The version of a file, as the effect below tells one from another.
  const version = `${file.mtime}:${file.size}`;
  // The last fetch started: the key and version of its file, its number (counting from 1), and when it started
  // (Date.now()). The version is "" once that fetch has failed, so that the version it was of counts as not yet read.
  const fetched = useRef({ key: "", version: "", n: 0, at: 0 });
  // The number of the fetch whose answer is in loaded, 0 for none. An answer is shown only if it is of a later fetch,
  // so a fetch's answer is not dropped when another starts while it is under way: a file growing by the second whose
  // fetch takes longer than ORCHESTRATOR_FILE_REFETCH_MS still shows anew once per fetch. It is also shown only if
  // its file is still the one asked for: a file chosen and left again before its answer came would otherwise replace
  // the text on show with "Loading…" until the file's own fetch answers.
  const shown = useRef(0);
  useEffect(() => {
    if (!visible || (fetched.current.key === wanted && fetched.current.version === version)) {
      return;
    }
    const read = () => {
      const n = fetched.current.n + 1;
      fetched.current = { key: wanted, version, n, at: Date.now() };
      const show = (content: Loaded) => {
        if (n > shown.current && fetched.current.key === wanted) {
          shown.current = n;
          setLoaded({ key: wanted, content });
        }
      };
      const lines = isOrchestratorFile(file.name) ? ORCHESTRATOR_FILE_LINES : undefined;
      api.fileText(project, run, file.name, lines).then(
        (text) => show({ text }),
        (error: Error) => {
          if (fetched.current.n === n) {
            fetched.current = { ...fetched.current, version: "" };
          }
          show({ error: error.message });
        },
      );
    };
    // Capped at the bound, so that a clock set back since the last fetch cannot put the next one off.
    const wait =
      fetched.current.key === wanted && isOrchestratorFile(file.name) ?
        Math.min(fetched.current.at + ORCHESTRATOR_FILE_REFETCH_MS - Date.now(), ORCHESTRATOR_FILE_REFETCH_MS)
      : 0;
    if (wait <= 0) {
      read();
      return;
    }
    const timer = setTimeout(read, wait);
    return () => clearTimeout(timer);
  }, [api, project, run, file.name, version, wanted, visible]);
  const content = loaded.key === wanted ? loaded.content : null;
  if (content === null) {
    return <p className="loading">Loading {file.name}…</p>;
  }
  if ("error" in content) {
    return <p className="problem">{content.error}</p>;
  }
  if (isOrchestratorFile(file.name)) {
    // A read of a file that is not empty gives no text only when its last line alone passes the host's byte cap.
    return <FileTail name={file.name} text={content.text} lastLineTooLong={content.text === "" && file.size > 0} />;
  }
  if (!file.name.endsWith(".md")) {
    return <pre className="run-file">{content.text}</pre>;
  }
  return (
    <article className="markdown">
      <Markdown remarkPlugins={[remarkGfm]} components={COMPONENTS} skipHtml>
        {content.text}
      </Markdown>
    </article>
  );
}

/** The last lines of an orchestrator's file named name, text the newest read of them, in a box that scrolls and follows
 * its end while the reader is there. Each read replaces the lines whole, and once the file passes
 * ORCHESTRATOR_FILE_LINES lines, or the engine's TAIL_MAX_BYTES, drops as many from the top as it adds at the bottom,
 * so while the reader is scrolled up the box keeps the text and the place they are reading, says newer output arrived
 * and offers to show it; they get it too by scrolling back to the end. lastLineTooLong true means the file is not empty but its last line
 * alone passes TAIL_MAX_BYTES, so the read gave none of it: the view says so rather than show an empty box as if the
 * file were. */
function FileTail({ name, text, lastLineTooLong }: { name: string; text: string; lastLineTooLong: boolean }) {
  const { ref, shown, held, toEnd } = useHeldWhileScrolledUp<HTMLPreElement, string>(text);
  return (
    <div className="run-file-tail">
      <p>Only the end of {name}: at most its last {ORCHESTRATOR_FILE_LINES} lines.</p>
      {lastLineTooLong && <p>Its last line is too long to show.</p>}
      {/* A Tab stop, so the arrow keys scroll it (axe's scrollable-region-focusable), as ScrollBox's. */}
      <pre ref={ref} className="run-file" aria-label={`the last lines of ${name}`} tabIndex={0}>
        {shown}
      </pre>
      <div className="newer-output">
        {/* Mounted, empty, while nothing is held, so that a screen reader announces the text when it comes. */}
        <p className="notice" role="status">
          {held && "New output arrived while you are scrolled up."}
        </p>
        {held && (
          <button
            type="button"
            onClick={() => {
              // The button goes once nothing is held: the focus goes to the box, so the arrow keys scroll what it
              // shows.
              ref.current?.focus();
              toEnd();
            }}
          >
            Show latest
          </button>
        )}
      </div>
    </div>
  );
}
