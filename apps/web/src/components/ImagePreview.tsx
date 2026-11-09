import { useEffect, useRef } from "react";
import type { AttachmentRef } from "@autopilot/contracts";
import { attachmentUrl } from "../lib/api";
import * as I from "./icons";

/** An attachment reference plus the optional caption an agent gave it. */
export type PreviewImage = AttachmentRef & { caption?: string };

/** Wrap to the next image, so the gallery never dead-ends. */
export function nextImageIndex(index: number, count: number): number {
  if (count <= 0) return 0;
  return (index + 1) % count;
}

/** Wrap to the previous image, so the gallery never dead-ends. */
export function previousImageIndex(index: number, count: number): number {
  if (count <= 0) return 0;
  return (index - 1 + count) % count;
}

/**
 * An in-app viewer for a gallery of images.
 *
 * The thumbnail grid keeps its small layout, but clicking one should not send
 * the user to a transient browser tab. This renders the full image over the
 * editor, with previous/next controls (and arrow-key equivalents) so a run's
 * screenshots can be compared without leaving the workbench.
 */
export function ImagePreview({
  images,
  index,
  onClose,
  onIndexChange,
}: {
  images: PreviewImage[];
  /** The image to show, or null when the viewer is closed. */
  index: number | null;
  onClose: () => void;
  onIndexChange: (index: number) => void;
}) {
  const current = index !== null && index >= 0 && index < images.length ? index : null;
  const open = current !== null;
  const image = current === null ? null : images[current];
  const multiple = images.length > 1;
  const closeRef = useRef<HTMLButtonElement | null>(null);
  const restoreRef = useRef<HTMLElement | null>(null);

  // Move focus into the viewer and return it to the thumbnail on close, so a
  // keyboard user is not stranded behind the dialog.
  useEffect(() => {
    if (!open) return;
    restoreRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    closeRef.current?.focus();
    return () => {
      restoreRef.current?.focus();
    };
  }, [open]);

  // Capture the keys before the app-level Escape handler can close the pane
  // behind this dialog as well.
  useEffect(() => {
    if (current === null) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onClose();
      } else if (event.key === "ArrowLeft" && multiple) {
        event.preventDefault();
        event.stopPropagation();
        onIndexChange(previousImageIndex(current, images.length));
      } else if (event.key === "ArrowRight" && multiple) {
        event.preventDefault();
        event.stopPropagation();
        onIndexChange(nextImageIndex(current, images.length));
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [current, images.length, multiple, onClose, onIndexChange]);

  if (current === null || !image) return null;

  const title = image.caption || image.name;

  return (
    <div
      className="overlay image-preview-overlay"
      onClick={(event) => {
        event.stopPropagation();
        if (event.target === event.currentTarget) onClose();
      }}
      onKeyDown={(event) => event.stopPropagation()}
    >
      <div className="image-preview" role="dialog" aria-modal="true" aria-label={`Image preview: ${title}`}>
        <div className="image-preview-head">
          <div className="image-preview-title">
            <span className="image-preview-name" title={title}>
              {title}
            </span>
            {image.caption ? (
              <span className="image-preview-file" title={image.name}>
                {image.name}
              </span>
            ) : null}
          </div>
          <span className="image-preview-count">
            {current + 1} / {images.length}
          </span>
          <button ref={closeRef} type="button" className="icon-btn" onClick={onClose} aria-label="Close preview">
            <I.IconX size={15} />
          </button>
        </div>

        <div className="image-preview-stage">
          {multiple ? (
            <button
              type="button"
              className="image-preview-nav prev"
              aria-label="Previous image"
              title="Previous image (←)"
              onClick={() => onIndexChange(previousImageIndex(current, images.length))}
            >
              <I.IconChevronRight size={18} />
            </button>
          ) : null}

          <img src={attachmentUrl(image.id)} alt={title} />

          {multiple ? (
            <button
              type="button"
              className="image-preview-nav next"
              aria-label="Next image"
              title="Next image (→)"
              onClick={() => onIndexChange(nextImageIndex(current, images.length))}
            >
              <I.IconChevronRight size={18} />
            </button>
          ) : null}
        </div>

        <div className="image-preview-foot">
          <span>{image.mimeType}</span>
          <span className="image-preview-hint">
            {multiple ? (
              <>
                <span className="kbd">←</span>
                <span className="kbd">→</span>
                <span>browse</span>
              </>
            ) : null}
            <span className="kbd">esc</span>
            <span>close</span>
          </span>
        </div>
      </div>
    </div>
  );
}
