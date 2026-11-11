import { useState } from "react";
import {
  attachmentForMention,
  parseAttachmentMentions,
  type AttachmentMention,
  type AttachmentRef,
} from "@autopilot/contracts";
import { ImagePreview } from "../../components/ImagePreview";
import { Markdown } from "../../components/Markdown";
import { AttachmentMentionChip } from "./AttachmentMentionChip";
import { EventAttachments } from "./EventAttachments";

/**
 * A prompt from the user, or the task objective that started the workstream.
 * Both use the same right-aligned bubble so the transcript reads as a
 * conversation rather than two kinds of status lines.
 *
 * Images named with `@⟦…⟧(attachment:…)` render inline where the user wrote
 * them. Everything else stays in the thumbnail row, so an image is never shown
 * twice.
 */
export function UserMessage({ text, attachments }: { text: string; attachments?: AttachmentRef[] }) {
  const [previewIndex, setPreviewIndex] = useState<number | null>(null);
  const images = attachments ?? [];
  const referenced = new Set<string>();
  for (const mention of parseAttachmentMentions(text)) {
    const attachment = attachmentForMention(mention, images);
    if (attachment) referenced.add(attachment.id);
  }
  const rest = images
    .map((attachment, index) => ({ attachment, index }))
    .filter(({ attachment }) => !referenced.has(attachment.id));

  const renderMention = (mention: AttachmentMention) => {
    const attachment = attachmentForMention(mention, images);
    const index = attachment ? images.findIndex((image) => image.id === attachment.id) : -1;
    return (
      <AttachmentMentionChip
        mention={mention}
        attachment={attachment}
        onOpen={index >= 0 ? () => setPreviewIndex(index) : undefined}
      />
    );
  };

  return (
    <div className="msg user-msg">
      <Markdown text={text} renderMention={renderMention} />
      <EventAttachments
        attachments={rest.map((item) => item.attachment)}
        indexes={rest.map((item) => item.index)}
        onOpen={setPreviewIndex}
      />
      <ImagePreview
        images={images}
        index={previewIndex}
        onClose={() => setPreviewIndex(null)}
        onIndexChange={setPreviewIndex}
      />
    </div>
  );
}
