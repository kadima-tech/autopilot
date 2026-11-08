import { useRef, useState, type ClipboardEvent, type DragEvent, type RefObject } from "react";
import {
  MAX_ATTACHMENTS,
  MAX_ATTACHMENT_BYTES,
  MAX_ATTACHMENT_TOTAL_BYTES,
  type ImageAttachmentInput,
} from "@autopilot/contracts";
import * as I from "./icons";

/**
 * Images attached in the browser before a command is sent.
 *
 * `data` is the bare base64 payload posted with the command; `preview` is a
 * data URL so the thumbnail appears immediately, without an upload round trip.
 */
export interface DraftAttachment {
  key: string;
  name: string;
  mimeType: string;
  size: number;
  data: string;
  preview: string;
}

const ACCEPTED_IMAGE = /^image\/(png|jpe?g|gif|webp|avif)$/i;
const ACCEPT_ATTRIBUTE = "image/png,image/jpeg,image/gif,image/webp,image/avif";

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function readImage(file: File): Promise<DraftAttachment> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new Error(`Could not read ${file.name}`));
    reader.onload = () => {
      const preview = String(reader.result ?? "");
      const comma = preview.indexOf(",");
      if (comma < 0) {
        reject(new Error(`Could not read ${file.name}`));
        return;
      }
      resolve({
        key: crypto.randomUUID(),
        name: file.name || "pasted-image",
        mimeType: file.type.toLowerCase(),
        size: file.size,
        data: preview.slice(comma + 1),
        preview,
      });
    };
    reader.readAsDataURL(file);
  });
}

export function useAttachments() {
  const [items, setItems] = useState<DraftAttachment[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const inputRef = useRef<HTMLInputElement | null>(null);

  const add = async (files: FileList | File[] | null | undefined) => {
    const all = Array.from(files ?? []);
    const list = all.filter((file) => file.type.startsWith("image/"));
    if (list.length === 0) {
      if (all.length > 0) setError("Only images can be attached.");
      return;
    }
    setError(null);

    const next: DraftAttachment[] = [];
    let total = items.reduce((sum, item) => sum + item.size, 0);
    for (const file of list) {
      if (items.length + next.length >= MAX_ATTACHMENTS) {
        setError(`You can attach up to ${MAX_ATTACHMENTS} images.`);
        break;
      }
      if (!ACCEPTED_IMAGE.test(file.type)) {
        setError(`${file.name}: use a PNG, JPEG, GIF, WebP, or AVIF image.`);
        continue;
      }
      if (file.size > MAX_ATTACHMENT_BYTES) {
        setError(`${file.name} is larger than ${formatSize(MAX_ATTACHMENT_BYTES)}.`);
        continue;
      }
      if (total + file.size > MAX_ATTACHMENT_TOTAL_BYTES) {
        setError(`Attachments are limited to ${formatSize(MAX_ATTACHMENT_TOTAL_BYTES)} in total.`);
        break;
      }
      try {
        const draft = await readImage(file);
        total += draft.size;
        next.push(draft);
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      }
    }
    if (next.length) setItems((current) => [...current, ...next]);
  };

  const openPicker = () => {
    const input = inputRef.current;
    if (!input) return;
    // Clear first so choosing the same file twice still fires a change event.
    input.value = "";
    input.click();
  };

  const remove = (key: string) => {
    setItems((current) => current.filter((item) => item.key !== key));
    setError(null);
  };

  const clear = () => {
    setItems([]);
    setError(null);
  };

  const payload = (): ImageAttachmentInput[] =>
    items.map(({ name, mimeType, data }) => ({ name, mimeType, data }));

  const onPaste = (event: ClipboardEvent<HTMLElement>) => {
    const files = Array.from(event.clipboardData.files).filter((file) => file.type.startsWith("image/"));
    if (files.length === 0) return;
    event.preventDefault();
    void add(files);
  };

  const dropProps = {
    onDragEnter: (event: DragEvent<HTMLElement>) => {
      event.preventDefault();
      setDragging(true);
    },
    onDragOver: (event: DragEvent<HTMLElement>) => {
      event.preventDefault();
      event.dataTransfer.dropEffect = "copy";
      if (!dragging) setDragging(true);
    },
    onDragLeave: (event: DragEvent<HTMLElement>) => {
      if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDragging(false);
    },
    onDrop: (event: DragEvent<HTMLElement>) => {
      event.preventDefault();
      event.stopPropagation();
      setDragging(false);
      void add(event.dataTransfer.files);
    },
  };

  return {
    items,
    error,
    dragging,
    inputRef,
    add,
    remove,
    clear,
    payload,
    openPicker,
    onPaste,
    dropProps,
  };
}

export function AttachButton({
  inputRef,
  onFiles,
  onPick,
}: {
  inputRef: RefObject<HTMLInputElement | null>;
  onFiles: (files: FileList | null) => void;
  onPick: () => void;
}) {
  return (
    <>
      <input
        ref={inputRef}
        type="file"
        accept={ACCEPT_ATTRIBUTE}
        multiple
        hidden
        onChange={(event) => {
          onFiles(event.target.files);
          event.target.value = "";
        }}
      />
      <button
        type="button"
        className="btn tiny"
        onClick={onPick}
        title="Attach images — you can also drag and drop or paste them"
      >
        <I.IconImage size={13} />
        Attach image
      </button>
    </>
  );
}

export function AttachmentStrip({
  items,
  onRemove,
}: {
  items: DraftAttachment[];
  onRemove: (key: string) => void;
}) {
  if (items.length === 0) return null;
  return (
    <div className="attachment-strip">
      {items.map((item) => (
        <div className="attachment-chip" key={item.key}>
          <img src={item.preview} alt="" />
          <div className="attachment-meta">
            <span className="attachment-name" title={item.name}>
              {item.name}
            </span>
            <span className="attachment-size">{formatSize(item.size)}</span>
          </div>
          <button
            type="button"
            className="attachment-remove"
            aria-label={`Remove ${item.name}`}
            onClick={() => onRemove(item.key)}
          >
            ×
          </button>
        </div>
      ))}
    </div>
  );
}

export function AttachmentError({ message }: { message: string | null }) {
  if (!message) return null;
  return <div className="attachment-error">{message}</div>;
}
