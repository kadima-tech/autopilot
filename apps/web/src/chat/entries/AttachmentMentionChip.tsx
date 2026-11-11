import type { AttachmentMention, AttachmentRef } from "@autopilot/contracts";
import { attachmentUrl } from "../../lib/api";
import * as I from "../../components/icons";

/**
 * An inline `@⟦name⟧` prompt mention.
 *
 * Conductor writes this marker where an image would appear. When the image was
 * imported too, the chip is a thumbnail that opens the viewer; when the file is
 * gone, it still shows the filename instead of raw punctuation.
 */
export function AttachmentMentionChip({
  mention,
  attachment,
  onOpen,
}: {
  mention: AttachmentMention;
  attachment: AttachmentRef | null;
  onOpen?: () => void;
}) {
  const content = (
    <>
      {attachment ? (
        <img src={attachmentUrl(attachment.id)} alt="" loading="lazy" />
      ) : (
        <I.IconImage size={12} />
      )}
      <span>{mention.name}</span>
    </>
  );
  if (!attachment) {
    return (
      <span
        className="attachment-mention missing"
        title={`${mention.name} is referenced here but its image is not available`}
      >
        {content}
      </span>
    );
  }
  return (
    <button
      type="button"
      className="attachment-mention"
      title={`Preview ${attachment.name}`}
      onClick={(event) => {
        event.stopPropagation();
        onOpen?.();
      }}
      onKeyDown={(event) => event.stopPropagation()}
    >
      {content}
    </button>
  );
}
