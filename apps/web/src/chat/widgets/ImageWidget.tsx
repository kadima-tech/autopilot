import type { ImageOutput } from "@autopilot/contracts";
import { SystemNote } from "../entries/SystemNote";
import { ImageGallery } from "./ImageGallery";

/** A published image is user-facing output, not part of the activity burst, so it always gets its own row. */
export function ImageWidget({ data }: { data: { image: ImageOutput | null } }) {
  return data.image ? (
    <div className="event-image">
      <ImageGallery images={[data.image]} compact />
    </div>
  ) : (
    <SystemNote>
      <span className="hint">An image was published, but its reference is unreadable.</span>
    </SystemNote>
  );
}
