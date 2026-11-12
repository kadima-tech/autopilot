import { useState } from "react";
import { attachmentUrl } from "../../lib/api";
import { ImagePreview, type PreviewImage } from "../../components/ImagePreview";

/** An attachment reference plus the optional caption an agent gave it. */
export type GalleryImage = PreviewImage;

/**
 * Screenshots and images published by an agent run.
 *
 * The bytes are referenced by attachment id and served by the control plane, so
 * the gallery survives a reload, a different client, and the run that produced
 * it. A caption is optional; the file name is the fallback alt text.
 *
 * Clicking a thumbnail opens the shared in-app viewer rather than a new browser
 * tab; the whole gallery is passed to it so the arrows can move between images.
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
  const [previewIndex, setPreviewIndex] = useState<number | null>(null);
  const current = previewIndex !== null && previewIndex >= 0 && previewIndex < images.length ? previewIndex : null;

  if (images.length === 0) return null;

  return (
    <>
      <div className={`image-gallery${compact ? " compact" : ""}${className ? ` ${className}` : ""}`}>
        {images.map((image, index) => (
          <figure className="image-gallery-item" key={image.id}>
            <button
              type="button"
              className="image-gallery-open"
              onClick={(event) => {
                // A gallery also appears inside clickable board cards; opening
                // the viewer must not also open the task the card represents.
                event.stopPropagation();
                setPreviewIndex(index);
              }}
              onKeyDown={(event) => event.stopPropagation()}
              title={image.caption ? `${image.caption} — ${image.name}` : `${image.name} (${image.mimeType})`}
              aria-label={`Preview ${image.caption || image.name}`}
            >
              <img src={attachmentUrl(image.id)} alt={image.caption || image.name} loading="lazy" />
            </button>
            {image.caption ? <figcaption>{image.caption}</figcaption> : null}
          </figure>
        ))}
      </div>
      <ImagePreview
        images={images}
        index={current}
        onClose={() => setPreviewIndex(null)}
        onIndexChange={setPreviewIndex}
      />
    </>
  );
}
