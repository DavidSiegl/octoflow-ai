import { useEffect, useState, type ComponentProps } from "react";
import Markdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import type { Api, Project, RunFile } from "../api";
import { OutsideLink } from "./OutsideLink";

interface Props {
  api: Api;
  project: Project;
  run: string;
  file: RunFile;
}

type Loaded = { text: string } | { error: string } | null;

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

/** A Markdown table in a box of its own that scrolls sideways (`.table-scroll`), so a table wider than the pane, such
 * as summary.md's Turns, keeps its words whole rather than breaking them. The box is a region named "Table" that
 * takes the focus, so the arrow keys scroll it; a table narrow enough not to scroll is a Tab stop too, where they do
 * nothing, as telling the two apart would mean measuring every table as the pane resizes. */
function ScrollingTable({ children }: ComponentProps<"table">) {
  return (
    <div className="table-scroll" role="region" aria-label="Table" tabIndex={0}>
      <table>{children}</table>
    </div>
  );
}

const COMPONENTS: Components = { a: HandoffLink, table: ScrollingTable };

/** A run's file rendered: a Markdown one (`.md`) as Markdown, raw HTML in it dropped and its links never followed in
 * the window (HandoffLink), any other as plain text; fetched again whenever its mtime or its size changes: the mtime
 * is in whole seconds, so a write within the second of the one read, which can have caught the first partway,
 * changes only the size. A newer version keeps the older text on show until it arrives; another file shows as
 * loading until it arrives. */
export function RunFileView({ api, project, run, file }: Props) {
  // What was last fetched, keyed by the file it is of but not the version: a newer version of the file on show
  // replaces the text only once it arrives, so the panel neither flashes nor changes height, while another file
  // selected since shows as loading, never as the last one.
  const [loaded, setLoaded] = useState<{ key: string; content: Loaded }>({ key: "", content: null });
  // The key of the file asked for, any version.
  const wanted = JSON.stringify([project, run, file.name]);
  useEffect(() => {
    let current = true;
    api.fileText(project, run, file.name).then(
      (text) => current && setLoaded({ key: wanted, content: { text } }),
      (error: Error) => current && setLoaded({ key: wanted, content: { error: error.message } }),
    );
    return () => {
      current = false;
    };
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
