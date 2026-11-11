import type { DesignCurrentState, DesignGrounding } from "@autopilot/contracts";
import * as I from "./icons";

function shortCommit(value: string | null | undefined): string {
  return value ? value.slice(0, 7) : "no commit";
}

/**
 * The current-state section of a design artifact.
 *
 * It renders only evidence that is attached to the pass: screenshots from the
 * stored grounding pack, the commit they were taken at, and the reuse/change/add
 * summary. A missing pack is shown as provisional, never filled with plausible
 * placeholder UI.
 */
export function DesignGroundingPanel({
  grounding,
  currentState,
  stageLabel,
}: {
  grounding: DesignGrounding | null | undefined;
  currentState?: DesignCurrentState | null;
  stageLabel?: string;
}) {
  const pack = grounding ?? null;
  const state = currentState ?? null;
  const provenance = state?.provenance ?? pack?.provenance ?? null;
  const screenshots = state?.screenshots ?? pack?.screens.filter((screen) => screen.captured) ?? [];
  const missing = state?.missing ?? pack?.missing ?? [];
  const reuse = state?.reuse ?? [];
  const change = state?.change ?? [];
  const add = state?.add ?? [];
  const newPatterns = state?.newPatterns ?? [];
  const provisional = state?.provisional ?? pack?.provisional ?? true;

  return <div className="design-grounding" aria-label="Current product grounding">
    <header className="design-grounding-head">
      <div>
        <span className="section-title">Current state{stageLabel ? ` · ${stageLabel}` : ""}</span>
        <p className="hint">
          The existing product this design starts from. Screenshots, components, tokens and conventions
          are pinned to the named commit and are evidence for this pass, not a second design system.
        </p>
      </div>
      <span className={`tag ${provisional ? "amber" : "green"}`}>
        {provisional ? "Provisional" : "Grounded"}
      </span>
    </header>

    {provenance ? <div className="design-grounding-provenance">
      <span className="tag">{provenance.repository.name}</span>
      <code title={provenance.commit}>{provenance.shortCommit}</code>
      <span className="hint">{provenance.ref}</span>
      <span className="hint">captured {provenance.capturedAt}</span>
      {provenance.runtimeUrl ? <span className="hint">from {provenance.runtimeUrl}</span> : null}
      {provenance.commitMatchesRuntime === false ? (
        <span className="tag red">running build differs</span>
      ) : provenance.commitMatchesRuntime === true ? (
        <span className="tag green">matches running build</span>
      ) : (
        <span className="tag muted">running build unverified</span>
      )}
    </div> : <div className="banner neutral" role="status">
      <strong>No named commit.</strong> This pass has no current-product grounding, so the proposal is
      provisional and must not present invented UI as the current state.
    </div>}

    {provisional ? <div className="design-grounding-provisional" role="status">
      <I.IconAlert size={12} />
      <span>
        Grounding is incomplete. The missing evidence is listed below and the proposal stays provisional
        until it is captured or the reviewer answers the open question.
      </span>
    </div> : null}

    <section className="design-grounding-section">
      <div className="task-page-panel-head">
        <span>Screenshots</span>
        <span className="count">{screenshots.length}</span>
      </div>
      {screenshots.length > 0 ? <div className="design-grounding-shots">
        {screenshots.map((screen) => <figure key={screen.id} className="design-grounding-shot">
          <a href={screen.url ?? "#"} target="_blank" rel="noreferrer">
            <img src={screen.url ?? ""} alt={screen.alt} loading="lazy" />
          </a>
          <figcaption>
            <strong>{screen.name}</strong>
            <span>{screen.route || "no route"}{screen.clicks?.length ? ` · clicks: ${screen.clicks.join(" > ")}` : ""}</span>
            <a href={screen.url ?? "#"} target="_blank" rel="noreferrer">open</a>
          </figcaption>
        </figure>)}
      </div> : <p className="empty-note">
        No screenshots were captured for this pass. The artifact says what is missing instead of
        substituting a mock of the current product.
      </p>}
    </section>

    <section className="design-grounding-section">
      <div className="task-page-panel-head">
        <span>Reuse / change / add</span>
      </div>
      <div className="design-grounding-impact">
        <div><strong>Reuse</strong>{reuse.length ? <ul>{reuse.map((item) => <li key={item}>{item}</li>)}</ul> : <p className="hint">Nothing claimed yet.</p>}</div>
        <div><strong>Change</strong>{change.length ? <ul>{change.map((item) => <li key={item}>{item}</li>)}</ul> : <p className="hint">No existing surface named.</p>}</div>
        <div><strong>Add</strong>{add.length ? <ul>{add.map((item) => <li key={item}>{item}</li>)}</ul> : <p className="hint">Nothing new claimed.</p>}</div>
      </div>
      {newPatterns.length > 0 ? <div className="design-grounding-new-patterns">
        <span className="section-title">Why an existing pattern is insufficient</span>
        <ul>
          {newPatterns.map((pattern) => <li key={pattern.name}>
            <strong>{pattern.name}</strong>
            <span>{pattern.whyExistingInsufficient}</span>
          </li>)}
        </ul>
      </div> : null}
    </section>

    {missing.length > 0 ? <section className="design-grounding-section">
      <div className="task-page-panel-head">
        <span>Missing current-product evidence</span>
        <span className="count">{missing.length}</span>
      </div>
      <ul className="design-grounding-missing">
        {missing.map((entry, index) => <li key={`${entry.kind}-${index}`}>
          <span className="tag muted">{entry.kind}</span>
          <span>{entry.detail}</span>
          {entry.route ? <code>{entry.route}</code> : null}
        </li>)}
      </ul>
    </section> : null}

    {pack ? <details className="design-grounding-inventory">
      <summary>Component, token and convention inventory ({pack.components.length}/{pack.tokens.length}/{pack.conventions.length})</summary>
      {pack.components.length > 0 ? <div>
        <span className="section-title">Components</span>
        <ul>{pack.components.map((component) => <li key={component.path}>
          <strong>{component.name}</strong> <code>{component.path}</code>
        </li>)}</ul>
      </div> : null}
      {pack.tokens.length > 0 ? <div>
        <span className="section-title">Tokens</span>
        <ul className="design-grounding-tokens">{pack.tokens.map((token) => <li key={token.name}>
          <code>{token.name}</code> <span>{token.value}</span>
        </li>)}</ul>
      </div> : null}
      {pack.conventions.length > 0 ? <div>
        <span className="section-title">Conventions</span>
        <ul>{pack.conventions.map((convention) => <li key={convention.name}>
          <strong>{convention.name}</strong>
          <span className="hint">{convention.evidence}</span>
        </li>)}</ul>
      </div> : null}
      {pack.notes.length > 0 ? <div>
        <span className="section-title">Capture notes</span>
        <ul>{pack.notes.map((note, index) => <li key={index}>{note}</li>)}</ul>
      </div> : null}
    </details> : null}
  </div>;
}
