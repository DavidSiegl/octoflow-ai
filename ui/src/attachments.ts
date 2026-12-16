import { useRef, useState } from "react";

/** Files the human attaches to a message to an agent: serve's limits on them, and how a sent message names them.
 * serve saves each file in the run directory and lists their paths after the message's text (engine/src/serve/attachments.rs
 * says how); useAttachments holds a box's attachments while they upload, and components/Attachments.tsx shows them. */

/** The most bytes one attachment may hold: serve's MAX_ATTACHMENT_BYTES, which must be the same. */
export const MAX_FILE_BYTES = 10 * 1024 * 1024;

/** The most bytes a message's attachments may hold together: serve's MAX_MESSAGE_ATTACHMENTS_BYTES, which must be the
 * same. */
export const MAX_MESSAGE_BYTES = 25 * 1024 * 1024;

/** The line serve puts before a message's list of attachments, each after it as "- <path>": its ATTACHED_FILES. */
const ATTACHED_FILES = "Attached files:";

/** A message as the agent got it, text as typed and the names of the files attached to it: text and names as
 * serve's message_text joined them (text, a blank line, then the list, or the list alone for a blank text), or all
 * of message as its text and no names when it does not end in such a list. A name is the file's as saved, without
 * the number serve put before it. */
export function attachedFiles(message: string): { text: string; names: string[] } {
  const at = message.startsWith(`${ATTACHED_FILES}\n`) ? 0 : message.lastIndexOf(`\n\n${ATTACHED_FILES}\n`);
  if (at < 0) {
    return { text: message, names: [] };
  }
  const listed = message.slice(message.indexOf(ATTACHED_FILES, at) + ATTACHED_FILES.length + 1).split("\n");
  if (listed.length === 0 || !listed.every((line) => line.startsWith("- /"))) {
    return { text: message, names: [] };
  }
  const names = listed.map((line) => (line.split("/").pop() ?? "").replace(/^\d+-/, ""));
  return { text: message.slice(0, at), names };
}

/** bytes as a size a person reads: "512 B", "1.5 KiB", "10.0 MiB". */
export function formatSize(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KiB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

/** Why file cannot be attached beside attachments already holding held bytes, as the box says it; null when it can.
 * serve refuses the same (and an empty body), so this only spares an upload it would refuse. */
export function refusal(file: { name: string; size: number }, held: number): string | null {
  if (file.size === 0) {
    return `${file.name} is empty.`;
  }
  if (file.size > MAX_FILE_BYTES) {
    return `${file.name} is ${formatSize(file.size)}, over the ${formatSize(MAX_FILE_BYTES)} a file may be.`;
  }
  if (held + file.size > MAX_MESSAGE_BYTES) {
    return `${file.name} would take the message's files past the ${formatSize(MAX_MESSAGE_BYTES)} they may be together.`;
  }
  return null;
}

/** A text paste of this many bytes (its UTF-8) or more becomes an attachment in place of text in the box. */
export const LONG_PASTE_BYTES = 8 * 1024;

/** One file attached to a message being written, and how its upload goes. */
export interface Chip {
  /** Unique among the chips of one useAttachments, whatever their key. */
  id: number;
  file: File;
  /** A data: URL of the file, for an image once it has been read; null for any other file, and until then. */
  thumbnail: string | null;
  /** "uploading" until serve answers; "uploaded" with the path serve saved it at; "failed" with why. */
  upload: { state: "uploading" } | { state: "uploaded"; path: string } | { state: "failed"; error: string };
  /** For a long paste (takePaste) whose Undo is still offered, as no edit came since: the text pasted, and the
   * selection of the box's text it was pasted over, as UTF-16 offsets, start inclusive and end exclusive. null for any
   * other chip. */
  pasted: Paste | null;
}

/** A text paste into a message box: its text, and the selection [start, end) of the box's text it replaces. */
export interface Paste {
  text: string;
  start: number;
  end: number;
}

/** The attachments of one message box, as useAttachments gives them. */
export interface Attachments {
  /** In the order they were added. */
  chips: Chip[];
  /** Why the last files added were not all attached, null when they were, or since a chip was removed or the
   * attachments sent. */
  refused: string | null;
  /** True while a chip is uploading or failed: the message cannot be sent then. */
  unsettled: boolean;
  /** The paths serve saved every chip's file at, in order, for the message to name. */
  paths: string[];
  /** Attach files, each one the limits allow (refusal) uploaded at once. */
  add(files: Iterable<File>): void;
  /** Take paste as the file pasted-<n>.txt when its text is LONG_PASTE_BYTES or more, n the lowest number no chip's
   * pasted file has, added as add does with its Undo offered until edited; returns whether it took it, so the box
   * leaves the text out, even when the limits refused it. A shorter paste is left to the box: false. */
  takePaste(paste: Paste): boolean;
  /** Withdraw every long paste's Undo, as the box's text has changed since. */
  edited(): void;
  /** Take away a long paste's chip whose Undo is offered, and return its paste for the box to put back; null, changing
   * nothing, for any other chip. */
  undo(id: number): Paste | null;
  /** Take a chip away; its file, if uploaded, stays where serve saved it. */
  remove(id: number): void;
  /** Upload a failed chip's file again. */
  retry(id: number): void;
  /** Drop every chip, as once their message is sent. */
  clear(): void;
}

/** The attachments of key's message box, each file uploaded by upload, which resolves to the path serve saved it at, or
 * rejects with why it could not. key is what the attachments belong to, as the session or the ask a draft is typed
 * for. The attachments of each key in kept are held too, for when it is key again; any other key's are dropped, so
 * that a key given again later starts empty, and an upload of theirs that settles after that is forgotten. By default
 * kept is empty: the attachments start empty whenever key changes. They outlive the box, which shows only while the
 * agent waits. upload is used for the files added at this render, so it may name what key does; it need not keep its
 * identity across renders. The functions it gives change at each render. */
export function useAttachments(
  upload: (file: File) => Promise<string>,
  key: unknown,
  kept: ReadonlySet<unknown> = new Set(),
): Attachments {
  // Each key's attachments, for key and those of kept that have any.
  const [held, setHeld] = useState<ReadonlyMap<unknown, Held>>(new Map());
  if ([...held.keys()].some((k) => k !== key && !kept.has(k))) {
    setHeld(new Map([...held].filter(([k]) => k === key || kept.has(k))));
  }
  const { chips, refused } = held.get(key) ?? EMPTY;
  const next = useRef(1);
  // Each change is made to key's attachments as they are when it lands, as an upload settles at any time.
  const change = (to: (was: Held) => Held) => setHeld((before) => new Map(before).set(key, to(before.get(key) ?? EMPTY)));
  // A chip's change lands on whichever key holds it then, none once its key is dropped.
  const changeChip = (id: number, to: (chip: Chip) => Chip) =>
    setHeld((before) => {
      const at = [...before].find(([, h]) => h.chips.some((c) => c.id === id));
      if (!at) {
        return before;
      }
      const [k, h] = at;
      return new Map(before).set(k, { ...h, chips: h.chips.map((c) => (c.id === id ? to(c) : c)) });
    });
  const send = (chip: Chip) => {
    upload(chip.file).then(
      (path) => changeChip(chip.id, (c) => ({ ...c, upload: { state: "uploaded", path } })),
      (error: Error) => changeChip(chip.id, (c) => ({ ...c, upload: { state: "failed", error: error.message } })),
    );
  };
  const attach = (files: Iterable<File>, pasted: Paste | null) => {
    let total = chips.reduce((sum, c) => sum + c.file.size, 0);
    const added: Chip[] = [];
    const refusals: string[] = [];
    for (const file of files) {
      const why = refusal(file, total);
      if (why) {
        refusals.push(why);
        continue;
      }
      total += file.size;
      added.push({ id: next.current++, file, thumbnail: null, upload: { state: "uploading" }, pasted });
    }
    change((was) => ({ chips: [...was.chips, ...added], refused: refusals.length > 0 ? refusals.join(" ") : null }));
    for (const chip of added) {
      send(chip);
      if (chip.file.type.startsWith("image/")) {
        const reader = new FileReader();
        reader.onload = () => {
          if (typeof reader.result === "string") {
            const thumbnail = reader.result;
            changeChip(chip.id, (c) => ({ ...c, thumbnail }));
          }
        };
        reader.readAsDataURL(chip.file);
      }
    }
  };
  const takePaste = (paste: Paste) => {
    const taken = new Set(chips.map((c) => c.file.name));
    let n = 1;
    while (taken.has(`pasted-${n}.txt`)) {
      n++;
    }
    const file = new File([paste.text], `pasted-${n}.txt`, { type: "text/plain" });
    if (file.size < LONG_PASTE_BYTES) {
      return false;
    }
    attach([file], paste);
    return true;
  };
  const undo = (id: number) => {
    const pasted = chips.find((c) => c.id === id)?.pasted ?? null;
    if (pasted) {
      change((was) => ({ chips: was.chips.filter((c) => c.id !== id), refused: null }));
    }
    return pasted;
  };
  const retry = (id: number) => {
    const chip = chips.find((c) => c.id === id);
    if (chip?.upload.state === "failed") {
      changeChip(id, (c) => ({ ...c, upload: { state: "uploading" } }));
      send(chip);
    }
  };
  return {
    chips,
    refused,
    unsettled: chips.some((c) => c.upload.state !== "uploaded"),
    paths: chips.flatMap((c) => (c.upload.state === "uploaded" ? [c.upload.path] : [])),
    add: (files) => attach(files, null),
    takePaste,
    edited: () => {
      if (chips.some((c) => c.pasted)) {
        change((was) => ({ ...was, chips: was.chips.map((c) => ({ ...c, pasted: null })) }));
      }
    },
    undo,
    remove: (id) => change((was) => ({ chips: was.chips.filter((c) => c.id !== id), refused: null })),
    retry,
    clear: () => change(() => EMPTY),
  };
}

/** One key's attachments in useAttachments: its chips, and why the last files added were not all attached (null when
 * they were). */
interface Held {
  chips: Chip[];
  refused: string | null;
}

const EMPTY: Held = { chips: [], refused: null };
