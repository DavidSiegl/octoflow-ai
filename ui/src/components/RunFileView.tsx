import { useEffect, useRef, useState, type ComponentProps } from "react";
import Markdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import type { Api, Project, RunFile } from "../api";
import { isOrchestratorFile } from "../runs";
import { OutsideLink } from "./OutsideLink";

interface Props {
  api: Api;
  project: Project;
  run: string;
  file: RunFile;
}

type Loaded = { text: string } | { error: string } | null;

/** The least time, in milliseconds, between the starts of two reads of the same orchestrator's file
 * (isOrchestratorFile). Such a file, run.log or an agent's `.acp.log`, can grow by the second to several MB while it
 * is on show; read whole each time, it would be fetched and drawn anew every second. Serve's `/file` has no way to
 * read only its tail, so it is read whole, less often. */
export const ORCHESTRATOR_FILE_REFETCH_MS = 5000;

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

const COMPONENTS: Components = { a: HandoffLink };

/** A run's file rendered: a Markdown one (`.md`) as Markdown, raw HTML in it dropped and its links never followed in
 * the window (HandoffLink), any other as plain text; fetched again whenever its mtime or its size changes (the mtime
 * is in whole seconds, so a write within the second of the one read, which can have caught the first partway,
 * changes only the size), at once for a file for the human, for one of the orchestrator's no sooner than
 * ORCHESTRATOR_FILE_REFETCH_MS after the last fetch of it started. A newer version keeps the older text on show until
 * it arrives; another file shows as loading until it arrives. */
export function RunFileView({ api, project, run, file }: Props) {
  // What was last fetched, keyed by the file it is of but not the version: a newer version of the file on show
  // replaces the text only once it arrives, so the panel neither flashes nor changes height, while another file
  // selected since shows as loading, never as the last one.
  const [loaded, setLoaded] = useState<{ key: string; content: Loaded }>({ key: "", content: null });
  // The key of the file asked for, any version.
  const wanted = JSON.stringify([project, run, file.name]);
  // The last fetch started: the key of its file, its number (counting from 1), and when it started (Date.now()). Only
  // its answer is shown: a newer version that comes while it is under way does not drop it, so that a file growing
  // faster than it can be fetched still shows anew once per fetch.
  const fetched = useRef({ key: "", n: 0, at: 0 });
  useEffect(() => {
    const read = () => {
      const n = fetched.current.n + 1;
      fetched.current = { key: wanted, n, at: Date.now() };
      api.fileText(project, run, file.name).then(
        (text) => fetched.current.n === n && setLoaded({ key: wanted, content: { text } }),
        (error: Error) => fetched.current.n === n && setLoaded({ key: wanted, content: { error: error.message } }),
      );
    };
    const wait =
      fetched.current.key === wanted && isOrchestratorFile(file.name) ? fetched.current.at + ORCHESTRATOR_FILE_REFETCH_MS - Date.now() : 0;
    if (wait <= 0) {
      read();
      return;
    }
    const timer = setTimeout(read, wait);
    return () => clearTimeout(timer);
  }, [api, project, run, file.name, file.mtime, file.size, wanted]);
  const content = loaded.key === wanted ? loaded.content : null;
  if (content === null) {
    return <p className="loading">Loading {file.name}…</p>;
  }
  if ("error" in content) {
    return <p className="problem">{content.error}</p>;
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
