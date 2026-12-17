import { useEffect, useRef, useState } from "react";
import type { Api, ChangedFile, ChangeSource, FileDiff, Project, RunRecord } from "../api";
import { diffLines, useRunChanges, type RunChangesRead } from "../changes";
import { prLabel } from "../runs";
import { OutsideLink } from "./OutsideLink";

interface Props {
  api: Api;
  project: Project;
  record: RunRecord;
  /** The run's whole change, as RunDetail reads it (useRunChanges), which also lists its saved rounds. */
  read: RunChangesRead;
  /** Whether the tab is on screen: no diff is read while it is false. */
  visible: boolean;
}

/** A run's Changes tab: Refresh, a picker of the change shown, the files it changed with their status and lines
 * added and removed, and the chosen one's unified diff, the first file's until one is chosen. The picker offers the
 * whole run's change, the default, and each saved round's own; the choice stays while the detail shows the run, the
 * whole run shown meanwhile whenever the round chosen is not offered, and a round's change is read only while it is
 * shown and visible. The diff is read while visible, again whenever the list
 * is read again, and keeps the text on show until the new one arrives. Says when the change is gone, linking the pull
 * request, and for a run without a worktree that the checkout's own changes are in it. */
export function ChangesView({ api, project, record, read, visible }: Props) {
  const [chosen, setChosen] = useState<string | null>(null);
  // The source picked, with the run it was picked for: another run's detail starts at the whole run.
  const [picked, setPicked] = useState<{ run: string; source: ChangeSource }>({ run: record.id, source: "run" });
  const rounds = read.changes?.rounds ?? [];
  // The whole run's while the round picked is not offered, as once close deleted the run's refs or while the whole
  // run's read fails, so the picker that leads back is never gone while a round is shown; the round again once it is.
  const offered = rounds.some((k) => picked.source === `round:${k}`);
  const source = picked.run === record.id && offered ? picked.source : "run";
  const roundRead = useRunChanges(api, project, record, source, visible && source !== "run");
  const shown = source === "run" ? read : roundRead;
  const changes = shown.changes;
  const files = changes && "files" in changes ? changes.files : [];
  const file = files.find((f) => f.path === chosen) ?? files[0];
  const refresh = () => {
    // The whole run's read too, which lists the rounds the picker offers.
    read.refresh();
    if (source !== "run") {
      roundRead.refresh();
    }
  };
  return (
    <div className="changes">
      <div className="changes-bar">
        <button type="button" onClick={refresh}>
          Refresh
        </button>
        {rounds.length > 0 && (
          <select
            aria-label="change shown"
            value={source}
            onChange={(e) => setPicked({ run: record.id, source: e.target.value as ChangeSource })}
          >
            <option value="run">Whole run</option>
            {rounds.map((k) => (
              <option key={k} value={`round:${k}`}>
                Round {k}
              </option>
            ))}
          </select>
        )}
        {changes && "source" in changes && ["worktree", "round"].includes(changes.source) && record.worktree === null && (
          <p className="note">
            This run works in the project's checkout, so this includes the checkout's own changes, not only the run's.
          </p>
        )}
      </div>
      {shown.error !== null ?
        <p className="problem">{shown.error}</p>
      : changes === null ?
        <p className="loading">Loading…</p>
      : "gone" in changes ?
        <p className="empty">
          This run's change is no longer on this computer: its worktree and its branch are gone.
          {record.pr && (
            <>
              {" "}
              Its pull request:{" "}
              <OutsideLink target={{ page: record.pr.url }} title={record.pr.url}>
                {prLabel(record.pr.url)}
              </OutsideLink>
            </>
          )}
        </p>
      : files.length === 0 ?
        <p className="empty">{source === "run" ? "Nothing changed since the base." : "Nothing changed in this round."}</p>
      : <div className="files-and-file">
          <ul className="files changed-files" aria-label="changed files">
            {files.map((f) => (
              <li key={f.path}>
                <button
                  type="button"
                  aria-label={`${f.path}, ${f.status}, ${counts(f)}`}
                  aria-current={f.path === file?.path ? "true" : undefined}
                  onClick={() => setChosen(f.path)}
                >
                  <span className={`change-status ${f.status}`} title={f.status}>
                    {f.status[0]?.toUpperCase()}
                  </span>
                  <span className="change-path">{f.old_path ? `${f.old_path} → ${f.path}` : f.path}</span>
                  <Counts file={f} />
                </button>
              </li>
            ))}
          </ul>
          {file && (
            <DiffView
              api={api}
              project={project}
              run={record.id}
              source={source}
              path={file.path}
              n={shown.n}
              visible={visible}
            />
          )}
        </div>
      }
    </div>
  );
}

/** A file's lines added and removed in words, or that it is binary. */
function counts(f: ChangedFile): string {
  return f.binary ? "binary" : `${f.added ?? 0} added, ${f.removed ?? 0} removed`;
}

function Counts({ file }: { file: ChangedFile }) {
  if (file.binary) {
    return <span className="change-counts">binary</span>;
  }
  return (
    <span className="change-counts">
      <span className="diff-added">+{file.added ?? 0}</span> <span className="diff-removed">−{file.removed ?? 0}</span>
    </span>
  );
}

type Loaded = FileDiff | { error: string };

/** The diff of path in run's change that source names, read whenever visible and source, path or n, the list's read,
 * is new to it; a newer read of the same file keeps the text on show until it arrives, another shows as loading. */
function DiffView({
  api,
  project,
  run,
  source,
  path,
  n,
  visible,
}: {
  api: Api;
  project: Project;
  run: string;
  source: ChangeSource;
  path: string;
  n: number;
  visible: boolean;
}) {
  const file = JSON.stringify([project, run, source, path]);
  const wanted = JSON.stringify([file, n]);
  // The read last started, by wanted; "" once it failed, so that it is tried again as visible turns true.
  const fetched = useRef("");
  const [loaded, setLoaded] = useState<{ file: string; diff: Loaded | null }>({
    file: "",
    diff: null,
  });
  useEffect(() => {
    if (!visible || fetched.current === wanted) {
      return;
    }
    fetched.current = wanted;
    api.fileDiff(project, run, path, source).then(
      (diff) => {
        if (fetched.current === wanted) {
          setLoaded({ file, diff });
        }
      },
      (error: Error) => {
        if (fetched.current === wanted) {
          fetched.current = "";
          setLoaded({ file, diff: { error: error.message } });
        }
      },
    );
  }, [api, project, run, source, path, file, wanted, visible]);
  const diff = loaded.file === file ? loaded.diff : null;
  if (diff === null) {
    return <p className="loading">Loading {path}…</p>;
  }
  if ("error" in diff) {
    return <p className="problem">{diff.error}</p>;
  }
  return (
    <div className="diff-and-note">
      {diff.cut && <p className="note">Only the start of this diff is shown: the rest is longer than the app reads.</p>}
      {/* A Tab stop, so the arrow keys scroll it, as FileTail's box. */}
      <pre className="run-file output diff" aria-label={`the diff of ${path}`} tabIndex={0}>
        {diffLines(diff.text).map(({ line, kind }, i) => (
          <span key={i} className={kind ? `diff-${kind}` : undefined}>
            {line}
            {"\n"}
          </span>
        ))}
      </pre>
    </div>
  );
}
