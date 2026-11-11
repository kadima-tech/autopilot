import type { AttachmentRef } from "@autopilot/contracts";
import { attachmentUrl } from "../../lib/api";

/** Images recorded with a task or a user message, served by attachment id. */
export function EventAttachments({
  attachments,
  indexes,
  onOpen,
}: {
  attachments?: AttachmentRef[];
  /** Index in the full message gallery, when some images are mentioned inline. */
  indexes?: number[];
  onOpen: (index: number) => void;
}) {
  if (!attachments?.length) return null;
  return (
    <div className="event-attachments">
      {attachments.map((attachment, localIndex) => (
        <button
          key={attachment.id}
          type="button"
          className="event-attachment-open"
          onClick={(event) => {
            event.stopPropagation();
            onOpen(indexes?.[localIndex] ?? localIndex);
          }}
          onKeyDown={(event) => event.stopPropagation()}
          title={`${attachment.name} (${attachment.mimeType})`}
          aria-label={`Preview ${attachment.name}`}
        >
          <img src={attachmentUrl(attachment.id)} alt={attachment.name} loading="lazy" />
        </button>
      ))}
    </div>
  );
}
