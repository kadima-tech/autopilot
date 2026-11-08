import type { AttachmentRef } from "@autopilot/contracts";
import { attachmentUrl } from "../lib/api";

/** An attachment reference plus the optional caption an agent gave it. */
export type GalleryImage = AttachmentRef & { caption?: string };

/**
 * Screenshots and images published by an agent run.
 *
 * The bytes are referenced by attachment id and served by the control plane, so
 * the gallery survives a reload, a different client, and the run that produced
 * it. A caption is optional; the file name is the fallback alt text.
 */
export function ImageGallery({
  images,
  className,
  compact = false,
}: {
  images: GalleryImage[];
  className?: string;
  /** Thumbnail-sized layout for inline activity rows. */
  compact?: boolean;
}) {
  if (images.length === 0) return null;

  return (
    <div className={`image-gallery${compact ? " compact" : ""}${className ? ` ${className}` : ""}`}>
      {images.map((image) => (
        <figure className="image-gallery-item" key={image.id}>
          <a
            href={attachmentUrl(image.id)}
            target="_blank"
            rel="noreferrer"
            title={image.caption ? `${image.caption} — ${image.name}` : `${image.name} (${image.mimeType})`}
          >
            <img src={attachmentUrl(image.id)} alt={image.caption || image.name} loading="lazy" />
          </a>
          {image.caption ? <figcaption>{image.caption}</figcaption> : null}
        </figure>
      ))}
    </div>
  );
}
