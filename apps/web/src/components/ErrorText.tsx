import { useState } from "react";

const HEADLINE_MAX = 280;

/**
 * Splits an error into the sentence a reader sees first and the detail behind
 * "Show details". The headline is the first line, clipped so a message stored
 * before errors were summarised (a raw JSON dump) cannot flood the page.
 */
export function splitError(text: string): { headline: string; details: string } {
  const trimmed = text.trim();
  const newline = trimmed.indexOf("\n");
  let headline = newline < 0 ? trimmed : trimmed.slice(0, newline).trim();
  let details = newline < 0 ? "" : trimmed.slice(newline + 1).trim();
  // A stored raw JSON dump starts on the first line ("…output: ["); keep the bracket with its body.
  const opener = /\s*[[{]$/.exec(headline);
  if (opener && details) {
    headline = headline.slice(0, opener.index);
    details = `${opener[0].trim()}\n${details}`;
  }
  if (headline.length > HEADLINE_MAX) {
    details = trimmed;
    headline = `${headline.slice(0, HEADLINE_MAX).trimEnd()}…`;
  }
  return { headline, details };
}

export function ErrorText({ text, className }: { text: string; className?: string }) {
  const [open, setOpen] = useState(false);
  const { headline, details } = splitError(text);
  return <span className={`error-text-block${className ? ` ${className}` : ""}`}>
    <span className="error-text-headline">{headline}</span>
    {details ? <>
      <button type="button" className="error-text-toggle" aria-expanded={open} onClick={() => setOpen((value) => !value)}>
        {open ? "Hide details" : "Show details"}
      </button>
      {open ? <pre className="error-text-details">{details}</pre> : null}
    </> : null}
  </span>;
}
