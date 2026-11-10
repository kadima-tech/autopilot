import { useEffect, useId, useRef, useState } from "react";
import type {
  DesignAnnotation,
  DesignArtifactFormat,
  DesignVersionView,
  DesignVisualOption,
} from "@autopilot/contracts";
import { Markdown } from "./Markdown";
import * as I from "./icons";

/** The image attached to a generated-image design artifact. */
export interface DesignProposalImage {
  prompt?: string;
  alt: string;
  url: string | null;
  available: boolean;
}

/**
 * One design proposal as the full-screen viewer needs it.
 *
 * This is a view model, not a store: opening a proposal never writes to the
 * review. The same proposal can come from a directions option or from a
 * reviewed version.
 */
export interface DesignProposal {
  id: string;
  name: string;
  summary?: string;
  format?: DesignArtifactFormat;
  html?: string;
  body?: string;
  annotations?: DesignAnnotation[];
  image?: DesignProposalImage | null;
}

/** The formats this viewer knows how to present, in the order of preference. */
export function proposalFormat(proposal: DesignProposal): DesignArtifactFormat {
  if (proposal.format) return proposal.format;
  if (proposal.html) return "html";
  if (proposal.image) return "image";
  return "markdown";
}

export const DESIGN_PROPOSAL_FORMAT_LABELS: Record<DesignArtifactFormat, string> = {
  markdown: "Annotated spec",
  html: "Interactive HTML prototype",
  image: "Generated image",
};

export function designProposalFromOption(option: DesignVisualOption): DesignProposal {
  return {
    id: option.id,
    name: option.name,
    summary: option.summary,
    format: option.html ? "html" : "markdown",
    html: option.html,
    body: option.body,
    annotations: option.annotations,
  };
}

export function designProposalFromVersion(version: DesignVersionView): DesignProposal {
  const artifact = version.artifact;
  return {
    id: version.id,
    name: artifact.title,
    summary: `v${version.version} · ${version.status.replaceAll("_", " ")}`,
    format: artifact.format,
    html: artifact.format === "html" ? artifact.body : undefined,
    body: artifact.format === "html" ? undefined : artifact.body,
    annotations: artifact.annotations,
    image: artifact.image,
  };
}

/**
 * Wrap an agent's self-contained HTML in the same strict policy the small
 * canvas previews use. The optional escape relay only adds a keyboard event:
 * the rendered artifact itself is unchanged.
 */
export function designPreviewDocument(body: string, options: { relayEscape?: boolean } = {}): string {
  const policy = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data: blob:; style-src 'unsafe-inline'; script-src 'unsafe-inline'; font-src data:; connect-src 'none'; form-action 'none'; base-uri 'none'">`;
  if (!options.relayEscape) return `${policy}${body}`;
  // A sandboxed frame becomes an opaque origin, so the parent cannot listen to
  // this document's keys directly. Relay only Escape so the full-screen viewer
  // still closes when focus is inside the prototype.
  const relay = `<script>window.addEventListener("keydown",function(event){if(event.key==="Escape"){event.preventDefault();event.stopPropagation();try{window.parent.postMessage({type:"autopilot:design-proposal-escape"},"*")}catch(error){}}},true);</script>`;
  return `${policy}${body.includes("</body>") ? body.replace("</body>", `${relay}</body>`) : `${body}${relay}`}`;
}

const FOCUSABLE = [
  "a[href]",
  "button:not([disabled])",
  "input:not([disabled])",
  "select:not([disabled])",
  "textarea:not([disabled])",
  '[tabindex]:not([tabindex="-1"])',
  "iframe",
].join(",");

function focusableIn(root: HTMLElement | null): HTMLElement[] {
  if (!root) return [];
  return [...root.querySelectorAll<HTMLElement>(FOCUSABLE)];
}

/**
 * Full-screen inspection for a design proposal.
 *
 * It is deliberately view-only: no Choose, Approve or gate control lives here.
 * HTML runs in a sandboxed frame, Markdown is read in a scrolling document and
 * an image gets zoom controls. Focus is trapped in the dialog and restored to
 * the proposal that opened it; Escape (also relayed from inside the frame)
 * closes it without touching the review.
 */
export function DesignProposalViewer({ proposal, onClose }: { proposal: DesignProposal; onClose: () => void }) {
  const format = proposalFormat(proposal);
  const titleId = useId();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const closeRef = useRef<HTMLButtonElement | null>(null);
  const frameRef = useRef<HTMLIFrameElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const [imageZoom, setImageZoom] = useState(1);
  const image = proposal.image ?? null;
  const annotationCount = proposal.annotations?.length ?? 0;
  const zoomableImage = format === "image" && image?.available === true && Boolean(image.url);

  useEffect(() => {
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const root = rootRef.current;
    closeRef.current?.focus();

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onCloseRef.current();
        return;
      }
      if (event.key !== "Tab") return;
      const nodes = focusableIn(root);
      if (!nodes.length) {
        event.preventDefault();
        root?.focus();
        return;
      }
      const first = nodes[0]!;
      const last = nodes[nodes.length - 1]!;
      const active = document.activeElement;
      const outside = !root?.contains(active);
      if (event.shiftKey && (active === first || outside)) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && (active === last || outside)) {
        event.preventDefault();
        first.focus();
      }
    };

    const onFocusIn = (event: FocusEvent) => {
      if (!root || root.contains(event.target as Node)) return;
      closeRef.current?.focus();
    };

    const onMessage = (event: MessageEvent) => {
      if (event.source !== frameRef.current?.contentWindow) return;
      if ((event.data as { type?: unknown } | null)?.type === "autopilot:design-proposal-escape") onCloseRef.current();
    };

    window.addEventListener("keydown", onKeyDown, true);
    // A dialog rendered inside the app can receive a synthesized key event on
    // document in tests or from an embedded control; listen there too so
    // Escape is never missed. The first handler to run preventDefaults.
    document.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("message", onMessage);
    document.addEventListener("focusin", onFocusIn, true);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("message", onMessage);
      document.removeEventListener("focusin", onFocusIn, true);
      if (previous?.isConnected) previous.focus();
    };
  }, []);

  const close = () => onCloseRef.current();

  const zoom = (next: number) => setImageZoom(Math.min(3, Math.max(1, next)));

  let artifact: React.ReactNode;
  if (zoomableImage && image) {
    artifact = <div className="design-proposal-image-scroll" data-zoom={imageZoom}>
      <img
        src={image.url ?? ""}
        alt={image.alt || proposal.name}
        style={{ width: `${imageZoom * 100}%` }}
      />
    </div>;
  } else if (format === "html" && proposal.html) {
    artifact = <iframe
      ref={frameRef}
      referrerPolicy="no-referrer"
      className="design-proposal-frame"
      title={`${proposal.name} full-screen preview`}
      sandbox="allow-scripts"
      srcDoc={designPreviewDocument(proposal.html, { relayEscape: true })}
    />;
  } else if (format === "image") {
    artifact = <div className="design-proposal-fallback" role="status">
      <I.IconImage size={28} />
      <h2>No image to inspect</h2>
      <p>
        {image?.available && image.url
          ? "The generated image could not be loaded for this preview."
          : "This proposal is a generated image, but no image file was attached to it."}
      </p>
      {image?.prompt ? <p className="design-proposal-fallback-note">Prompt: {image.prompt}</p> : null}
      {proposal.body ? <div className="design-proposal-fallback-body"><Markdown text={proposal.body} /></div> : null}
    </div>;
  } else if (proposal.body) {
    artifact = <div className="design-proposal-doc"><Markdown text={proposal.body} /></div>;
  } else {
    artifact = <div className="design-proposal-fallback" role="status">
      <I.IconAlert size={28} />
      <h2>Preview not available</h2>
      <p>This proposal did not include a renderable artifact. The design ticket keeps its name and annotations so it can still be reviewed there.</p>
    </div>;
  }

  return <div className="design-proposal-overlay" onMouseDown={(event) => { if (event.target === event.currentTarget) close(); }}>
    <div
      ref={rootRef}
      className="design-proposal-viewer"
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
      data-format={format}
      tabIndex={-1}
    >
      <header className="design-proposal-head">
        <div className="design-proposal-heading">
          <span className="tag design-proposal-format" data-format={format}>
            {DESIGN_PROPOSAL_FORMAT_LABELS[format]}
          </span>
          <strong id={titleId}>{proposal.name}</strong>
          {proposal.summary ? <span className="design-proposal-summary">{proposal.summary}</span> : null}
        </div>
        <span className="grow" />
        {zoomableImage ? <div className="design-proposal-zoom" role="group" aria-label="Image zoom">
          <button type="button" className="btn tiny" aria-label="Zoom out" disabled={imageZoom <= 1} onClick={() => zoom(imageZoom - 0.5)}>−</button>
          <button type="button" className="btn tiny design-proposal-zoom-value" aria-label="Reset image zoom" onClick={() => zoom(1)}>{Math.round(imageZoom * 100)}%</button>
          <button type="button" className="btn tiny" aria-label="Zoom in" disabled={imageZoom >= 3} onClick={() => zoom(imageZoom + 0.5)}>+</button>
        </div> : null}
        <button ref={closeRef} type="button" className="icon-btn" aria-label="Close full screen" onClick={close}>
          <I.IconX size={16} />
        </button>
      </header>

      <div className="design-proposal-body" data-annotations={annotationCount > 0}>
        <div className="design-proposal-artifact">{artifact}</div>
        {annotationCount > 0 ? <aside className="design-proposal-annotations" aria-label="Design annotations">
          <div className="design-proposal-annotations-head">
            <strong>Annotations</strong>
            <span className="count">{annotationCount}</span>
          </div>
          <ul>
            {(proposal.annotations ?? []).map(annotation => <li key={annotation.id}>
              <strong>{annotation.id} · {annotation.target}</strong>
              <span>{annotation.note}</span>
            </li>)}
          </ul>
        </aside> : null}
      </div>

      <footer className="design-proposal-foot">
        <span>View only · gate decisions stay on the design ticket</span>
        <span className="grow" />
        <span className="design-proposal-hint">
          {format === "html" ? "Scroll and interact inside the prototype" : format === "image" ? "Zoom or scroll to inspect the image" : "Scroll to read the full artifact"}
        </span>
        <span className="kbd">esc</span>
        <span>close</span>
      </footer>
    </div>
  </div>;
}
