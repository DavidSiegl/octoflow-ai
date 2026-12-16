import { type Attachments, formatSize } from "../attachments";

/** The chips of attachments: each file's name and size, an image's thumbnail, how its upload goes, and × to remove
 * it; a failed one with why and Retry. disabled while the message is being sent. */
export function AttachmentChips({ attachments, disabled }: { attachments: Attachments; disabled: boolean }) {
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
