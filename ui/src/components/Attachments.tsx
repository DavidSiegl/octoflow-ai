import { type Attachments, formatSize } from "../attachments";

/** The chips of attachments: each file's name and size, an image's thumbnail, how its upload goes, and × to remove
 * it; a failed one with why and Retry; a long paste's, while its Undo is offered (Chip.pasted), Undo, which calls
 * onUndo with the chip's id. disabled while the message is being sent. */
export function AttachmentChips({
  attachments,
  disabled,
  onUndo,
}: {
  attachments: Attachments;
  disabled: boolean;
  onUndo: (id: number) => void;
}) {
  return (
    <>
      {attachments.chips.length > 0 && (
        <ul className="attachments" aria-label="Attached files">
          {attachments.chips.map((chip) => (
            <li key={chip.id} className={`chip ${chip.upload.state}`}>
              {chip.thumbnail && <img src={chip.thumbnail} alt="" />}
              <span className="name">{chip.file.name}</span> <span className="size">{formatSize(chip.file.size)}</span>
              {chip.upload.state === "uploading" && <span className="state"> uploading…</span>}
              {chip.upload.state === "failed" && (
                <>
                  <span className="state problem"> failed: {chip.upload.error}</span>
                  <button type="button" disabled={disabled} onClick={() => attachments.retry(chip.id)}>
                    Retry
                  </button>
                </>
              )}
              {chip.pasted && (
                <button type="button" aria-label={`Undo ${chip.file.name}`} disabled={disabled} onClick={() => onUndo(chip.id)}>
                  Undo
                </button>
              )}
              <button
                type="button"
                aria-label={`Remove ${chip.file.name}`}
                disabled={disabled}
                onClick={() => attachments.remove(chip.id)}
              >
                ×
              </button>
            </li>
          ))}
        </ul>
      )}
      {attachments.refused && (
        <p className="problem" role="alert">
          {attachments.refused}
        </p>
      )}
    </>
  );
}
