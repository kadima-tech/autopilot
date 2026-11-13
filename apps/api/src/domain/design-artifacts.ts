import {
  DESIGN_STAGE_LABELS,
  designModeLabel,
  type DesignArtifact,
  type DesignContext,
  type DesignDirectionVariant,
  type DesignGrounding,
  type DesignIntent,
  type DesignOutputMode,
  type DesignProposalImpact,
  type DesignPrototypeLink,
  type DesignSkillPack,
  type DesignStage,
  type DesignVersionView,
  type DesignVisualOption,
} from "@autopilot/contracts";
import { expectedArtifactFormat } from "./design-artifact-contract";

type ReviewForArtifact = {
  id: string;
  projectId: string;
  title: string;
  brief: string;
  mode: DesignOutputMode;
  packId: string | null;
  intent: DesignIntent;
  designContext: DesignContext;
  designForTaskId: string | null;
};

export interface DesignStageContext {
  review: ReviewForArtifact;
  pack: DesignSkillPack | null;
  stage: DesignStage;
  versionNumber: number;
  priorVersions: DesignVersionView[];
  chosenDirection: DesignDirectionVariant | null;
  notes: string;
  grounding: DesignGrounding;
  /** Requested breadth of this directions iteration. */
  designCount?: number;
  /** True only for an explicit prototype run, which forces a clickable document. */
  prototype?: boolean;
}

const HEADING = /^#{1,6}\s+(.+?)\s*$/;

function extractSections(markdown: string): Array<{ heading: string; body: string }> {
  const lines = String(markdown ?? "").replace(/\r\n?/g, "\n").split("\n");
  const sections: Array<{ heading: string; body: string }> = [];
  let current: { heading: string; lines: string[] } | null = null;
  for (const line of lines) {
    const match = HEADING.exec(line);
    if (match) {
      if (current) sections.push({ heading: current.heading, body: current.lines.join("\n").trim() });
      current = { heading: match[1]!.trim(), lines: [] };
      continue;
    }
    if (current) current.lines.push(line);
  }
  if (current) sections.push({ heading: current.heading, body: current.lines.join("\n").trim() });
  return sections;
}

function section(sections: Array<{ heading: string; body: string }>, ...needles: string[]): string | null {
  for (const needle of needles) {
    const found = sections.find((entry) => entry.heading.toLowerCase().includes(needle.toLowerCase()));
    if (found?.body.trim()) return found.body.trim();
  }
  return null;
}

function firstParagraph(markdown: string): string {
  const paragraph = String(markdown ?? "")
    .split(/\n\s*\n/)
    .map((part) => part.trim())
    .find(Boolean);
  return paragraph ?? "";
}

function indent(markdown: string, prefix = "  "): string {
  return markdown
    .split("\n")
    .map((line) => (line.trim() ? `${prefix}${line}` : line))
    .join("\n");
}

function truncate(text: string, max: number): string {
  const value = text.trim();
  if (value.length <= max) return value;
  return `${value.slice(0, Math.max(0, max - 1)).trimEnd()}…`;
}

function escapeHtml(value: string): string {
  return String(value)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function intentLabel(context: DesignStageContext): string {
  return context.review.intent === "iteration" ? "Iteration" : "New feature";
}

function contextBullets(values: string[], fallback: string): string {
  return values.length > 0 ? values.map((value) => `- ${value}`).join("\n") : fallback;
}

function uniqueStrings(values: string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const value of values) {
    const trimmed = String(value ?? "").trim();
    if (!trimmed || seen.has(trimmed.toLowerCase())) continue;
    seen.add(trimmed.toLowerCase());
    out.push(trimmed);
  }
  return out;
}

function groundingReuse(context: DesignStageContext): string[] {
  return uniqueStrings([
    ...context.review.designContext.patterns,
    ...context.grounding.components.slice(0, 8).map((component) => component.name),
  ]);
}

function groundingChange(context: DesignStageContext): string[] {
  if (context.review.designContext.screens.length > 0) {
    return uniqueStrings(context.review.designContext.screens);
  }
  return context.review.designContext.route ? [context.review.designContext.route] : [];
}

function newSurfaceJustification(context: DesignStageContext, name: string): string {
  const provenance = context.grounding.provenance;
  const reuse = groundingReuse(context);
  const prefix = reuse.length > 0 ? `It reuses ${reuse.join(", ")}. ` : "";
  if (!provenance) {
    return `${prefix}No current-product commit was captured, so this addition cannot yet be justified against the existing product. Capture the missing evidence before G2.`;
  }
  if (context.grounding.provisional) {
    return `${prefix}Grounding is provisional (${context.grounding.missing.length} item(s) missing), so this addition is not yet verified against ${provenance.repository.name} at ${provenance.shortCommit}.`;
  }
  return `${prefix}No existing component at ${provenance.repository.name}@${provenance.shortCommit} provides ${name.toLowerCase()}, so the proposal adds this surface instead of inventing a parallel pattern.`;
}

function directionImpact(context: DesignStageContext, direction: DesignDirectionVariant): DesignProposalImpact {
  return {
    reuse: groundingReuse(context),
    change: groundingChange(context),
    add: [direction.name],
    newPatternJustification: newSurfaceJustification(context, direction.name),
  };
}

function reviewPrefix(context: DesignStageContext) {
  const pack = context.pack ? ` · pack: ${context.pack.name}` : " · built-in prompts";
  return `_${intentLabel(context)} · ${designModeLabel(context.review.mode)}${pack} · version ${context.versionNumber}_`;
}

function briefArtifact(context: DesignStageContext): DesignArtifact {
  const sections = extractSections(context.review.brief);
  const problem = section(sections, "problem", "context", "why") ?? firstParagraph(context.review.brief);
  const goals = section(sections, "goal", "success", "outcome");
  const nonGoals = section(sections, "non-goal", "not doing", "out of scope");
  const constraints = section(sections, "constraint", "boundar", "assumption");
  const questions = section(sections, "question", "open");
  const evidence = section(sections, "evidence", "signal", "measure");

  const body = [
    `# Design brief — ${context.review.title}`,
    "",
    reviewPrefix(context),
    "",
    "## Problem",
    "",
    truncate(problem || context.review.brief, 5000),
    "",
    "## What this review must decide",
    "",
    `The design for **${context.review.title}** must settle the user-facing shape and behaviour before implementation starts. This brief is the G1 artifact: approved here, it becomes immutable.`,
    "",
    "## Intent",
    "",
    context.review.intent === "iteration"
      ? "**Iteration.** Improve the built surface without regressing what already works."
      : "**New feature.** Shape a new surface from the idea and the patterns already in the product.",
    "",
    "## Current surface and evidence",
    "",
    context.review.intent === "iteration"
      ? [
          context.review.designContext.route
            ? `- Route: \`${context.review.designContext.route}\``
            : "- Route: not supplied yet.",
          "- Components in scope:",
          contextBullets(context.review.designContext.components, "  - Not supplied yet."),
          "- Screens/states today:",
          contextBullets(context.review.designContext.screens, "  - Not supplied yet."),
          "- Evidence from the built UI:",
          context.review.designContext.evidence || "  - No evidence supplied yet.",
        ].join("\n")
      : [
          "- Existing patterns to reuse:",
          contextBullets(context.review.designContext.patterns, "  - Reuse the planning ticket and board patterns."),
          context.review.designContext.route
            ? `- Entry point: \`${context.review.designContext.route}\``
            : "- Entry point: the feature ticket that requested this design.",
        ].join("\n"),
    "",
    "## Success criteria",
    "",
    goals
      ? goals
      : [
          "- A first-time user can explain what the surface is for without a walkthrough.",
          "- The primary entry point from a ticket is reachable in one action and keeps project/ticket context.",
          "- A reviewer can point at each fixed stage artifact and the decision it records.",
        ].join("\n"),
    "",
    "## Non-goals for v1",
    "",
    nonGoals
      ? nonGoals
      : [
          "- No second design application: the project Design surface is the only design workspace.",
          "- No multi-reviewer approvals, comment threads or share links.",
          "- No automatic implementation or worker start from the review.",
          "- No Figma import/export or arbitrary third-party skill installation.",
        ].join("\n"),
    "",
    "## Constraints",
    "",
    constraints
      ? constraints
      : [
          "- One decision maker per review.",
          "- Every stage produces its fixed artifact; there are exactly three human gates.",
          "- An approved version is immutable and pinned.",
          "- Only modes a configured harness can actually produce are offered.",
        ].join("\n"),
    "",
    "## Evidence / signals to check",
    "",
    evidence
      ? evidence
      : [
          "- The project Design tab and the ticket entry both resolve to the same review record.",
          "- Re-running a stage creates a new version without changing an approved one.",
          "- Handoff creates exactly one planning ticket and no worker.",
        ].join("\n"),
    "",
    "## Open questions",
    "",
    questions
      ? questions
      : [
          "- Which detail must remain on the Design surface versus the implementation ticket?",
          "- Which states are mandatory in the first implementation (empty, error, long content, keyboard-only)?",
        ].join("\n"),
    "",
    "## G1 checklist",
    "",
    "- [ ] The problem is stated in user-visible terms.",
    "- [ ] v1 non-goals are explicit.",
    "- [ ] Success criteria are checkable, not aspirational.",
    "- [ ] The brief keeps the single-decision-maker constraint.",
    "- [ ] Approving this version will lock it.",
    "",
    "## Working brief (author input)",
    "",
    context.review.brief,
  ].join("\n");

  return {
    kind: "brief",
    format: "markdown",
    title: `Brief — ${context.review.title}`,
    body,
    meta: {
      generator: "builtin-v1",
      packId: context.pack?.id ?? null,
      source: "review.brief",
    },
  };
}

function critiqueArtifact(context: DesignStageContext): DesignArtifact {
  const sections = extractSections(context.review.brief);
  const risks = section(sections, "risk", "assumption", "constraint");
  const questions = section(sections, "question", "open");
  const packCritique = context.pack?.prompts.critique;
  const intentFindings =
    context.review.intent === "iteration"
      ? [
          "### Blocker — evidence is thin",
          "",
          context.review.designContext.evidence
            ? `The critique must be evidenced by the built UI. Recorded evidence: ${truncate(context.review.designContext.evidence, 900)}`
            : "No evidence from the built UI was supplied. The critique must name what is missing (screenshots, analytics, review notes) rather than guess at usage.",
          "",
          "### Blocker — the change can regress what stays",
          "",
          `The iteration touches ${context.review.designContext.route ? `\`${context.review.designContext.route}\`` : "an unrecorded route"} and ${context.review.designContext.components.length > 0 ? context.review.designContext.components.join(", ") : "unrecorded components"}. The Spec must separate **changes** from **stays** and name the regression test for each unchanged behaviour.`,
          "",
          "### Follow-up — pattern drift",
          "",
          "An iteration is where a local patch quietly becomes a second pattern. Name the existing pattern this change extends and the one it must not fork.",
        ]
      : [
          "### Blocker — missing states and edge cases",
          "",
          "The new surface must design empty, zero, loading, error, long-content and keyboard-only states. A happy path alone is not a complete brief.",
          "",
          "### Blocker — pattern conflict",
          "",
          "Name the existing pattern this feature reuses. If it needs a new navigation, card or dialog shape, the conflict with the current product must be decided before G2.",
          "",
          "### Follow-up — evidence gap",
          "",
          "A new feature has no built-UI evidence yet. The brief must state which assumption the first implementation should test.",
        ];
  const body = [
    `# Critique — ${context.review.title}`,
    "",
    reviewPrefix(context),
    "",
    "## Adversarial read",
    "",
    context.review.intent === "iteration"
      ? "The brief is treated as incomplete on purpose. This critique is evidence-based: it reads the built route, components and screens before accepting the change."
      : "The brief is treated as incomplete on purpose. This critique attacks the idea, its missing states and its conflicts with existing patterns.",
    "",
    "## Findings",
    "",
    ...intentFindings,
    "",
    "### Blocker — the entry point can be read as a second app",
    "",
    "A project Design tab plus a ticket action is only one surface if both resolve to the same versioned review record. If the ticket action opens a separate workspace, the flow has already forked. The implementation must prove the ticket entry selects an existing project review or creates one in place.",
    "",
    "### Blocker — a later draft could silently become implementation input",
    "",
    "Spec versions are drafts until G3. The review must store the pinned spec version on the review itself, not merely the latest spec row. Handoff and the implementation ticket must reference that pinned id, and re-running Spec after G3 must not move the pin.",
    "",
    "### Blocker — unsupported output modes must not degrade",
    "",
    "Generated image output is only real if a configured harness can produce it. When no harness qualifies, the review must stop before a version is inserted and show the reason. A placeholder image is worse than an unavailable mode.",
    "",
    "### Follow-up — pack coverage is partial by design",
    "",
    context.pack
      ? `**${context.pack.name}** declares ${context.pack.stages.map((stage) => DESIGN_STAGE_LABELS[stage]).join(" and ")}. The remaining stages use the built-in prompts. The UI must say this rather than implying the pack owns the whole flow.`
      : "No pack is selected, so every stage uses the built-in prompt. The review must not imply a skill pack is active.",
    "",
    "### Follow-up — the gate is a decision, not a checkbox",
    "",
    "G1, G2 and G3 are separate decisions. A rejected gate must leave the stage open, and only an approved gate may advance. The gate history is part of the record.",
    "",
    "### Answered by the brief",
    "",
    "Single decision maker, no comment threads, no share links, no automatic implementation and no worker start are explicit v1 boundaries. The critique does not reopen them.",
    "",
    "## Risks named in the brief",
    "",
    risks ? truncate(risks, 2500) : "The brief names no explicit risks; treat that as a gap to close before G2.",
    "",
    "## Questions that must be answered before directions",
    "",
    questions ? truncate(questions, 2500) : "- Which failure state is most expensive if the first implementation ignores it?",
    "",
    "## Stage prompt (recorded for provenance)",
    "",
    packCritique ? `_Selected pack prompt:_\n\n${indent(packCritique)}` : "_Built-in Critique prompt applies._",
  ].join("\n");

  return {
    kind: "critique",
    format: "markdown",
    title: `Critique — ${context.review.title}`,
    body,
    meta: {
      generator: "builtin-v1",
      packId: context.pack?.id ?? null,
      source: "approved brief + adversarial stage prompt",
      findings: 6,
    },
  };
}

function baseDirectionVariants(context: DesignStageContext): DesignDirectionVariant[] {
  const title = context.review.title.replace(/^Design:\s*/, "");
  if (context.pack?.id === "design-shotgun") {
    return [
      {
        id: "direction-surface",
        name: "Same-surface review tab",
        summary: `Keep ${title} inside the project's existing detail surface as a tab, with a stage rail and one artifact panel. Ticket entry opens the same tab with the ticket preselected.`,
        tradeoffs: [
          "Fewest new concepts; reuses project navigation and permissions.",
          "The tab must stay legible while the project page already carries repositories, harnesses and integrations.",
        ],
        bestFor: "Teams that already live in the project page and want design in the same context.",
      },
      {
        id: "direction-workspace",
        name: "Focused review workspace",
        summary: `Open ${title} as a focused, full-width review workspace reached from the project or a ticket, with a stage rail, pinned spec and version history in one column.`,
        tradeoffs: [
          "More room for long artifacts and gate decisions.",
          "Feels closer to a second app, so navigation back to project/ticket must be explicit.",
        ],
        bestFor: "Reviews where reading long specs and comparing versions is the main activity.",
      },
      {
        id: "direction-ticket-first",
        name: "Ticket-first review entry",
        summary: `Start ${title} from a ticket and keep the ticket as the home, with the project Design surface acting as an index over ticket-attached reviews.`,
        tradeoffs: [
          "Matches where the design request usually originates.",
          "Project-level reviews without a ticket need a clear entry path of their own.",
        ],
        bestFor: "Planning boards where every design effort starts from a ticket.",
      },
      {
        id: "direction-conversation",
        name: "Conversation-led studio",
        summary: `Make ${title} a working conversation with the design agent, with the four visual options in a separate review tab that can be referenced from the conversation.`,
        tradeoffs: [
          "Questions and feedback stay next to the reasoning that produced each design.",
          "A separate visual tab is needed so the conversation never buries the designs.",
        ],
        bestFor: "Ambiguous briefs where the first job is deciding what to design.",
      },
    ];
  }
  return [
    {
      id: "direction-surface",
      name: "Single-surface entry",
      summary: `Add ${title} to the existing project surface with the fewest new navigation concepts. Reuse the current project context and open the same record from a ticket.`,
      tradeoffs: [
        "Lowest implementation cost and the least duplicate state.",
        "Competes for space with existing project sections.",
      ],
      bestFor: "A first release that must stay inside one app.",
    },
    {
      id: "direction-guided",
      name: "Guided stage rail",
      summary: `Make ${title} a guided rail: Brief, Critique, Directions, Spec, Handoff with gate badges and one artifact panel at a time.`,
      tradeoffs: [
        "Makes the three gates and stage order hard to miss.",
        "Long artifacts need careful scrolling and version history access.",
      ],
      bestFor: "Reviews that need process discipline more than free-form browsing.",
    },
    {
      id: "direction-ticket-first",
      name: "Ticket-first entry",
      summary: `Start ${title} from the ticket and keep the project Design surface as the portfolio index.`,
      tradeoffs: [
        "Matches the common starting point for design work.",
        "Project-only reviews still need an explicit create path.",
      ],
      bestFor: "Ticket-driven design execution.",
    },
    {
      id: "direction-conversation",
      name: "Conversation-led studio",
      summary: `Discuss ${title} with the design agent, then compare the four visual options in a dedicated review tab that keeps earlier designs referenceable.`,
      tradeoffs: [
        "Resolves ambiguity before pixels are spent on it.",
        "Requires the conversation and the visualizer to stay in sync.",
      ],
      bestFor: "Briefs whose real question is still being discovered.",
    },
  ];
}

/**
 * Breadth is a per-iteration choice. The built-in set has four strong
 * structures; the extras keep a request for five to eight materially different
 * rather than repeating the first four.
 */
function directionVariantsBase(context: DesignStageContext): DesignDirectionVariant[] {
  const base = baseDirectionVariants(context);
  const title = context.review.title.replace(/^Design:\s*/, "");
  const requested = Math.max(1, Math.min(8, Math.trunc(context.designCount ?? 4)));
  const extras: DesignDirectionVariant[] = [
    {
      id: "direction-compact",
      name: "Compact decision sheet",
      summary: `Reduce ${title} to one dense sheet: the decision, the evidence and the consequence, with secondary detail folded away.`,
      tradeoffs: [
        "Fastest to scan when every reviewer already knows the context.",
        "Easy to hide a consequence that a newcomer needed to see.",
      ],
      bestFor: "A narrow decision with an expert reviewer.",
    },
    {
      id: "direction-side-panel",
      name: "In-place side panel",
      summary: `Keep ${title} in the surface it affects and slide the review into a side panel that preserves the work underneath.`,
      tradeoffs: [
        "The reviewer can compare the proposal with the real screen.",
        "Narrow windows force the panel and the page to compete for space.",
      ],
      bestFor: "Changes that are easier to judge next to the live surface.",
    },
    {
      id: "direction-progressive",
      name: "Progressive disclosure",
      summary: `Start ${title} with the one decision and reveal evidence, history and alternatives only when the reviewer asks for them.`,
      tradeoffs: [
        "Keeps the first screen honest about what must be decided.",
        "A reviewer who needs the evidence must know it exists.",
      ],
      bestFor: "Reviews with one consequential choice and a lot of supporting detail.",
    },
    {
      id: "direction-role-based",
      name: "Role-based review path",
      summary: `Give ${title} a short path for the decision owner and a deeper evidence path for the reviewer who signs off.`,
      tradeoffs: [
        "Matches how approval and evidence work in practice.",
        "Two paths can drift unless they share one artifact record.",
      ],
      bestFor: "Reviews where the approver and the author are different people.",
    },
  ];
  const pool = [...base, ...extras];
  return pool.slice(0, requested);
}

function directionVariants(context: DesignStageContext): DesignDirectionVariant[] {
  return directionVariantsBase(context).map((direction) => ({
    ...direction,
    impact: direction.impact ?? directionImpact(context, direction),
  }));
}

function directionMockup(index: number, direction: DesignDirectionVariant, title: string): string {
  const product = escapeHtml(title.replace(/^Design:\s*/, ""));
  const variants = [
    `<div class="frame"><div class="nav"><span></span><span></span><span></span></div>
     <div class="split"><aside><b>Projects</b><i></i><i></i><i></i></aside><section><h1>Surface review</h1><p>${product}</p><div class="row"></div><div class="row"></div><div class="row short"></div></section></div></div>`,
    `<div class="frame center"><div class="card"><h1>Review one decision</h1><p>${product}</p><div class="choice"></div><div class="choice"></div><button>Continue</button></div></div>`,
    `<div class="frame top"><div class="bar"></div><main><h1>${product}</h1><div class="grid"><div></div><div></div><div></div><div></div></div></main></div>`,
    `<div class="frame chat"><div class="bubbles"><span></span><span class="me"></span><span></span></div><div class="canvas"><h1>Four options</h1><div class="tiles"><i></i><i></i><i></i><i></i></div></div></div>`,
  ];
  return `<!doctype html><html><head><meta charset="utf-8"><style>
    :root { color-scheme: light; }
    * { box-sizing: border-box; }
    body { margin: 0; padding: 12px; font-family: ui-sans-serif, -apple-system, "Segoe UI", sans-serif; background: #f5f2ec; color: #211f24; height: 240px; overflow: hidden; }
    .frame { border: 1px solid #d9d1c5; border-radius: 10px; background: #fffdf9; padding: 10px; height: 214px; overflow: hidden; }
    .nav { display: flex; gap: 5px; align-items: center; margin-bottom: 8px; }
    .nav span { width: 7px; height: 7px; border-radius: 50%; background: #d9d1c5; }
    .split { display: grid; grid-template-columns: 92px 1fr; gap: 10px; }
    aside { background: #f2eee6; border-radius: 7px; padding: 8px; display: flex; flex-direction: column; gap: 7px; font-size: 9px; }
    aside i { height: 6px; border-radius: 3px; background: #ddd5c7; }
    section h1, .card h1 { font-size: 13px; margin: 0; }
    section p { font-size: 9px; margin: 2px 0 0; color: #7a7064; }
    .row { height: 13px; border-radius: 4px; background: #eee9df; margin-top: 7px; }
    .row.short { width: 65%; }
    .center { display: grid; place-items: center; background: #e9e4da; }
    .card { width: 78%; background: #fffdf9; border: 1px solid #d9d1c5; border-radius: 10px; padding: 12px; box-shadow: 0 8px 18px #3b31271a; }
    .card p { font-size: 9px; margin: 2px 0 0; color: #7a7064; }
    .choice { height: 26px; border: 1px solid #d9d1c5; border-radius: 7px; margin-top: 7px; display: flex; align-items: center; padding: 0 8px; font-size: 9px; }
    button { margin-top: 8px; border: 0; border-radius: 6px; background: #211f24; color: #fff; padding: 6px 10px; font-size: 9px; }
    .bar { height: 22px; border-radius: 6px; background: #211f24; margin-bottom: 10px; }
    .grid { display: grid; grid-template-columns: 1fr 1fr; gap: 7px; }
    .grid div { height: 52px; border-radius: 7px; background: linear-gradient(135deg, #efe9df, #e4dccd); }
    .chat { display: grid; grid-template-columns: 1fr 1.1fr; gap: 8px; }
    .bubbles { display: flex; flex-direction: column; gap: 6px; }
    .bubbles span { height: 18px; width: 78%; border-radius: 9px; background: #efe9df; }
    .bubbles .me { align-self: flex-end; background: #211f24; width: 58%; }
    .canvas { background: #f7f3ec; border-radius: 7px; padding: 8px; }
    .canvas h1 { font-size: 11px; margin: 0; }
    .tiles { display: grid; grid-template-columns: 1fr 1fr; gap: 5px; margin-top: 7px; }
    .tiles i { height: 38px; border-radius: 5px; background: #e2dacd; border: 1px solid #cfc5b5; }
  </style></head><body>${variants[index] ?? variants[0]}</body></html>`;
}

function visualOptions(directions: DesignDirectionVariant[], title: string): DesignVisualOption[] {
  return directions.map((direction, index) => ({
    id: direction.id,
    name: direction.name,
    summary: direction.summary,
    html: directionMockup(index, direction, title),
    ...(direction.impact ? { impact: direction.impact } : {}),
    body: [
      `## ${direction.name}`,
      "",
      direction.summary,
      "",
      ...direction.tradeoffs.map((tradeoff) => `- ${tradeoff}`),
      "",
      `**Best for:** ${direction.bestFor}`,
    ].join("\n"),
  }));
}

function directionsArtifact(context: DesignStageContext): DesignArtifact {
  const directions = directionVariants(context);
  const comparison = [
    "| Option | New concepts | Decision clarity | Version traceability | Best fit |",
    "| --- | --- | --- | --- | --- |",
    ...directions.map((direction, index) => {
      const concepts = ["low", "medium", "low", "medium"][index] ?? "medium";
      const gates = ["medium", "high", "medium", "high"][index] ?? "medium";
      const trace = ["high", "high", "high", "high"][index] ?? "high";
      return `| ${direction.name} | ${concepts} | ${gates} | ${trace} | ${direction.bestFor} |`;
    }),
  ].join("\n");
  const body = [
    `# Designs — ${context.review.title}`,
    "",
    reviewPrefix(context),
    "",
    `## ${directions.length} design option${directions.length === 1 ? "" : "s"}`,
    "",
    ...directions.flatMap((direction, index) => [
      `### ${index + 1}. ${direction.name}`,
      "",
      direction.summary,
      "",
      "Tradeoffs:",
      ...direction.tradeoffs.map((tradeoff) => `- ${tradeoff}`),
      "",
      `Best for: ${direction.bestFor}`,
      "",
    ]),
    "## Comparison",
    "",
    comparison,
    "",
    "## Recommendation",
    "",
    `Recommend **${directions[0]!.name}** because it keeps the review inside the existing project surface while preserving the fixed stage record. Pick exactly one design; the choices are material, not colour variants.`,
    "",
    "## Checklist",
    "",
    `- [ ] The ${directions.length} design${directions.length === 1 ? "" : "s"} differ in structure or workflow, not only styling.`,
    "- [ ] Each design names a real tradeoff.",
    "- [ ] The recommended design is testable in v1.",
    "- [ ] Picking one design hands it to engineering.",
    "",
    "## Author notes",
    "",
    context.notes.trim() || "_No extra notes were supplied for this run._",
  ].join("\n");

  return {
    kind: "directions",
    format: "markdown",
    title: `Designs — ${context.review.title}`,
    body,
    directions,
    options: visualOptions(directions, context.review.title),
    meta: {
      generator: "builtin-v1",
      packId: context.pack?.id ?? null,
      variantCount: directions.length,
      requestedCount: context.designCount ?? directions.length,
      producedCount: directions.length,
    },
  };
}

function chosenDirection(context: DesignStageContext): DesignDirectionVariant {
  if (context.chosenDirection) return context.chosenDirection;
  const directionsVersion = [...context.priorVersions]
    .reverse()
    .find((version) => version.stage === "directions" && version.artifact.directions?.length);
  const fallback = directionsVersion?.artifact.directions?.[0];
  if (fallback) return fallback;
  throw new Error("G2 must choose a direction before Spec can run");
}

function specAnnotations(context: DesignStageContext, direction: DesignDirectionVariant): DesignArtifact["annotations"] {
  return [
    {
      id: "A1",
      target: "Feature ticket",
      note: `Needs design on ${context.review.designForTaskId ?? "the feature ticket"} creates one linked design ticket on the same board.`,
    },
    {
      id: "A2",
      target: "Design ticket",
      note: "Same statuses and columns as any ticket. Its stage and pending gate are shown on the card and detail.",
    },
    {
      id: "A3",
      target: "Stage rail",
      note: "Brief → Critique → Directions → Spec → Handoff, with G1/G2/G3 gate markers and version counts.",
    },
    {
      id: "A4",
      target: "Artifact panel",
      note: `Renders the ${designModeLabel(context.review.mode)} for the selected stage/version.`,
    },
    {
      id: "A5",
      target: "Gate bar",
      note: "Only the pending gate is actionable. Approved versions are labelled and immutable.",
    },
    {
      id: "A6",
      target: "G3 handoff",
      note: "Pins the spec, attaches it to the linked implementation ticket, marks the design ticket done and never starts a worker.",
    },
    {
      id: "A7",
      target: "Direction",
      note: `${direction.name} — ${direction.summary}`,
    },
  ];
}

function acceptanceCriteria(context: DesignStageContext): string {
  const sections = extractSections(context.review.brief);
  const criteria = section(sections, "success", "acceptance", "outcome", "goal");
  if (criteria) return criteria;
  return [
    "- The project Design surface and a ticket entry resolve to one review record.",
    "- Stage order is enforced; no stage after a pending gate can produce an artifact.",
    "- Exactly three gates exist; approval is recorded once and rejection leaves the stage open.",
    "- Re-running a stage creates a new version and never edits an approved one.",
    "- Handoff uses the pinned G3 spec and creates exactly one planning ticket.",
    "- Unsupported output modes and packs are visibly unavailable with a reason.",
  ].join("\n");
}

function specMarkdown(context: DesignStageContext, direction: DesignDirectionVariant): string {
  const annotations = specAnnotations(context, direction) ?? [];
  return [
    `# Design spec — ${context.review.title}`,
    "",
    reviewPrefix(context),
    "",
    `**Chosen direction (G2):** ${direction.name}`,
    "",
    direction.summary,
    "",
    "## Scope",
    "",
    context.review.intent === "iteration"
      ? `Iterate on ${context.review.title} inside the existing route/components. The pinned spec is the change contract for that built surface.`
      : `Build the ${context.review.title} surface as one feature-scoped design. The ticket that requested it is the implementation ticket; the design ticket owns the loop.`,
    "",
    context.review.intent === "iteration" ? "## Changes vs stays" : "## Existing patterns reused",
    "",
    context.review.intent === "iteration"
      ? [
          "- **Changes:**",
          contextBullets(context.review.designContext.screens, "  - The screens named in the brief."),
          "- **Stays:**",
          contextBullets(context.review.designContext.patterns, "  - Existing routes, permissions and keyboard paths."),
          context.review.designContext.evidence
            ? `- **Evidence:** ${truncate(context.review.designContext.evidence, 1200)}`
            : "- **Evidence:** to be attached before G3.",
        ].join("\n")
      : [
          contextBullets(context.review.designContext.patterns, "- Planning card, ticket detail and stage rail patterns."),
          context.review.designContext.route
            ? `- Entry: \`${context.review.designContext.route}\``
            : "- Entry: the feature ticket that requested this design.",
        ].join("\n"),
    "",
    "## Layout and flow",
    "",
    "1. **Project Design tab.** Lists reviews for the project with status, mode, pack, current stage and pending gate. Primary action: new review.",
    "2. **Review header.** Shows project/ticket links, mode, pack, current gate and pinned spec id. No worker-start control.",
    "3. **Stage rail.** Brief, Critique, Directions, Spec, Handoff. A stage is locked until its predecessor and gate are satisfied.",
    "4. **Artifact panel.** Renders the selected version in its fixed format. Markdown is rendered as text; HTML runs in a sandboxed frame; image artifacts are only possible when a harness qualifies.",
    "5. **Gate bar.** Approve or reject the pending gate with a note. G2 shows the directions and requires one choice. G3 pins the exact spec version.",
    "6. **Ticket entry.** Starting from a ticket creates or opens a review attached to that ticket and the project.",
    "",
    "## Wireframe (low-fi)",
    "",
    "```text",
    "+--------------------------------------------------------------+",
    "| Project > Design                          [ New review ]     |",
    "+---------------------+----------------------------------------+",
    "| Reviews             | Review: <title>             G2 pending |",
    "| - <title> G2        | Brief ✓  Critique ✓  Directions ● ...  |",
    "| - <title> done      |----------------------------------------|",
    "|                     | Artifact: directions v2                |",
    "|                     | [variant cards + comparison table]     |",
    "|                     |----------------------------------------|",
    "|                     | Gate: choose one direction  [Approve]  |",
    "+---------------------+----------------------------------------+",
    "```",
    "",
    "## Annotations",
    "",
    ...annotations.map((annotation) => `- **${annotation.id} · ${annotation.target}** — ${annotation.note}`),
    "",
    "## States",
    "",
    "- **Empty:** no reviews yet; show modes and packs with availability so the first action is informed.",
    "- **Loading:** skeleton/row placeholder; never render gate controls before versions load.",
    "- **Blocked:** no qualified harness; show the reason and keep the review at the same stage without a version.",
    "- **Gate rejected:** stage remains open; history records the rejection and note.",
    "- **Handed off:** show the one implementation ticket and the pinned spec id; disable further stage runs.",
    "- **Long content:** artifact panel scrolls independently; stage rail and gate bar stay visible.",
    "- **Keyboard-only:** stage tabs, direction choice and gate actions are real buttons with visible focus.",
    "",
    "## Accessibility",
    "",
    "- Use a tablist for stages and `aria-selected` for the active version.",
    "- Gate status is text, not colour alone; version status reads approved/draft.",
    "- The HTML prototype frame is sandboxed and has an accessible title.",
    "",
    "## Data and API",
    "",
    "- `design_reviews` stores project/ticket attachment, mode, pack, current stage and pinned ids.",
    "- `design_versions` is append-only; artifact content is never updated.",
    "- `design_gate_decisions` records approved/rejected decisions and the chosen direction.",
    "- Read endpoints expose capabilities, review summaries and one full review.",
    "",
    "## Acceptance criteria",
    "",
    acceptanceCriteria(context),
    "",
    "## Out of scope",
    "",
    "- Multi-reviewer approvals, comments and share links.",
    "- Auto-implementation, worker start, Figma import/export.",
    "- Arbitrary third-party skill installation.",
    "",
    "## Pin",
    "",
    "This spec is a draft until G3 approves it. G3 sets `pinned_spec_version_id`; handoff and the implementation ticket must use that exact version, not a later draft.",
  ].join("\n");
}

function prototypeHtml(context: DesignStageContext, direction: DesignDirectionVariant): string {
  const title = escapeHtml(context.review.title);
  const directionName = escapeHtml(direction.name);
  const stageNames = ["Brief", "Critique", "Directions", "Spec", "Handoff"] as const;
  const annotations = specAnnotations(context, direction) ?? [];
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>${title} — design review prototype</title>
<style>
  :root { color-scheme: dark; --bg:#0c0d0f; --panel:#121316; --panel2:#17191d; --line:#262930; --text:#e9eaed; --dim:#9aa0a9; --faint:#6a707a; --accent:#6b96f5; --green:#3fb950; --amber:#d29922; }
  * { box-sizing: border-box; }
  body { margin:0; font:13px/1.5 -apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif; background:var(--bg); color:var(--text); }
  header { display:flex; align-items:center; gap:12px; padding:12px 16px; border-bottom:1px solid var(--line); background:var(--panel); }
  header strong { font-size:14px; }
  header span { color:var(--dim); }
  .badge { margin-left:auto; border:1px solid #5f4720; background:#2a2111; color:var(--amber); border-radius:999px; padding:3px 9px; font-size:11px; }
  main { display:grid; grid-template-columns:220px 1fr; min-height:calc(100vh - 50px); }
  aside { border-right:1px solid var(--line); padding:12px; }
  aside h2 { margin:0 0 8px; font-size:11px; text-transform:uppercase; letter-spacing:.06em; color:var(--faint); }
  .stage { display:flex; align-items:center; gap:8px; width:100%; text-align:left; padding:8px; border:1px solid transparent; border-radius:6px; background:none; color:var(--dim); cursor:pointer; font:inherit; }
  .stage[aria-selected="true"] { border-color:var(--accent); background:#182033; color:var(--text); }
  .stage .num { width:18px; height:18px; border-radius:50%; border:1px solid var(--line); display:grid; place-items:center; font-size:10px; }
  section { padding:16px; display:none; }
  section.active { display:block; }
  section h1 { margin:0 0 6px; font-size:18px; }
  .sub { color:var(--dim); margin:0 0 14px; }
  .card { border:1px solid var(--line); background:var(--panel); border-radius:8px; padding:12px; margin:0 0 10px; }
  .card h3 { margin:0 0 4px; font-size:13px; }
  .card p { margin:0; color:var(--dim); }
  .annotations { margin:0; padding-left:18px; color:var(--dim); }
  .gate { display:flex; align-items:center; gap:10px; margin-top:14px; padding-top:12px; border-top:1px solid var(--line); }
  .gate button { font:inherit; color:var(--text); background:#22345b; border:1px solid var(--accent); border-radius:6px; padding:6px 10px; cursor:pointer; }
  .gate .hint { color:var(--faint); font-size:11px; }
  @media (max-width:700px) { main { grid-template-columns:1fr; } aside { border-right:0; border-bottom:1px solid var(--line); } }
</style>
</head>
<body>
<header>
  <strong>${title}</strong>
  <span>${escapeHtml(context.review.projectId)} · ${escapeHtml(designModeLabel(context.review.mode))}</span>
  <span class="badge">G3 pending · spec draft</span>
</header>
<main>
  <aside aria-label="Review stages">
    <h2>Stages</h2>
    ${stageNames
      .map(
        (stage, index) =>
          `<button class="stage" data-target="${index}" aria-selected="${index === 3 ? "true" : "false"}"><span class="num">${index + 1}</span>${stage}</button>`,
      )
      .join("\n    ")}
  </aside>
  <div>
    <section data-stage="0"><h1>Brief</h1><p class="sub">Framing, users, non-goals and the decision this review must make.</p><div class="card"><h3>Problem</h3><p>${escapeHtml(truncate(firstParagraph(context.review.brief), 700))}</p></div><div class="gate"><span class="hint">G1 · approved version is immutable</span></div></section>
    <section data-stage="1"><h1>Critique</h1><p class="sub">Adversarial read of the approved brief.</p><div class="card"><h3>Blocker</h3><p>A ticket entry that opens a different workspace than the project Design surface forks the flow. Both must resolve to one review record.</p></div><div class="card"><h3>Blocker</h3><p>A later spec draft must never become implementation input; handoff references the G3 pin.</p></div></section>
    <section data-stage="2"><h1>Directions</h1><p class="sub">Choose one material direction at G2.</p><div class="card"><h3>${directionName}</h3><p>${escapeHtml(direction.summary)}</p></div><div class="gate"><span class="hint">G2 · choose exactly one direction</span></div></section>
    <section data-stage="3" class="active"><h1>Spec</h1><p class="sub">${escapeHtml(designModeLabel(context.review.mode))} · chosen direction: ${directionName}</p><div class="card"><h3>Layout</h3><p>Project Design tab on the left, stage rail and one artifact panel. Gate bar stays visible while the artifact scrolls.</p></div><div class="card"><h3>Annotations</h3><ul class="annotations">${annotations.map((annotation) => `<li><strong>${escapeHtml(annotation.id)} · ${escapeHtml(annotation.target)}</strong> — ${escapeHtml(annotation.note)}</li>`).join("")}</ul></div><div class="gate"><button type="button" onclick="document.querySelector('.badge').textContent='G3 approved · spec pinned'">Approve &amp; pin this spec</button><span class="hint">Interactive prototype only — this does not approve the real review.</span></div></section>
    <section data-stage="4"><h1>Handoff</h1><p class="sub">One engineering ticket. No worker start.</p><div class="card"><h3>Implementation ticket</h3><p>Created after G3, referencing the pinned spec version and the chosen direction.</p></div></section>
  </div>
</main>
<script>
  const buttons = [...document.querySelectorAll('.stage')];
  const sections = [...document.querySelectorAll('section[data-stage]')];
  for (const button of buttons) {
    button.addEventListener('click', () => {
      for (const other of buttons) other.setAttribute('aria-selected', String(other === button));
      for (const section of sections) section.classList.toggle('active', section.dataset.stage === button.dataset.target);
    });
  }
</script>
</body>
</html>`;
}

function specArtifact(context: DesignStageContext): DesignArtifact {
  const direction = chosenDirection(context);
  if (context.review.mode === "generated-image") {
    throw new Error(
      "Generated image output is unavailable: no configured harness reports image generation. Choose the annotated spec or HTML prototype mode.",
    );
  }
  const format = expectedArtifactFormat("spec", context.review.mode);
  const selectedOption = [...context.priorVersions]
    .reverse()
    .find((version) => version.stage === "directions" && version.artifact.options?.length)
    ?.artifact.options?.find((option) => option.id === direction.id);
  // An explicit prototype run always builds a click-through document. A static
  // option preview may be the visual reference for the direction, but only the
  // prototype document may be presented as interactive.
  const body =
    format === "html" && !context.prototype && selectedOption?.html
      ? selectedOption.html
      : format === "html"
        ? prototypeHtml(context, direction)
        : specMarkdown(context, direction);
  const source = [...context.priorVersions]
    .reverse()
    .find(
      (version) =>
        version.stage === "directions" &&
        version.artifact.directions?.some((entry) => entry.id === direction.id),
    );
  const prototype: DesignPrototypeLink | undefined =
    format === "html" && source
      ? {
          prototype: true,
          label: "Prototype",
          directionId: direction.id,
          directionName: direction.name,
          sourceVersionId: source.id,
          sourceVersion: source.version,
          iteration: source.version,
        }
      : undefined;
  return {
    kind: "spec",
    format,
    title:
      format === "html"
        ? `Interactive prototype — ${context.review.title}`
        : `Annotated spec — ${context.review.title}`,
    body,
    impact: selectedOption?.impact ?? direction.impact ?? directionImpact(context, direction),
    annotations:
      context.prototype || !selectedOption?.annotations?.length
        ? specAnnotations(context, direction)
        : selectedOption.annotations,
    ...(prototype ? { prototype } : {}),
    meta: {
      generator: "builtin-v1",
      packId: context.pack?.id ?? null,
      directionId: direction.id,
      directionName: direction.name,
      optionId: context.prototype ? null : selectedOption?.id ?? null,
      mode: context.review.mode,
      prototype: Boolean(context.prototype),
      iteration: source?.version ?? null,
    },
  };
}

function handoffArtifact(
  context: DesignStageContext,
  pinnedSpec: DesignVersionView,
  direction: DesignDirectionVariant | null,
  ticket: { id: string; title: string } | null,
): DesignArtifact {
  const body = [
    `# Handoff — ${context.review.title}`,
    "",
    reviewPrefix(context),
    "",
    "## Approved input",
    "",
    `- Pinned spec: **version ${pinnedSpec.version}** (\`${pinnedSpec.id}\`)`,
    `- Chosen direction: **${direction?.name ?? context.chosenDirection?.name ?? "selected at G2"}**`,
    `- Spec mode: ${designModeLabel(context.review.mode)}`,
    `- Stage harness: ${pinnedSpec.harness}`,
    "",
    "## Implementation scope",
    "",
    "Build the approved, pinned design. The implementation ticket is a planning item; this flow never starts a worker or writes code.",
    "",
    "## Acceptance criteria",
    "",
    acceptanceCriteria(context),
    "",
    "## Out of scope / follow-ups",
    "",
    "- No automatic implementation or worker start from this review.",
    "- No multi-reviewer approvals, comments or share links.",
    "- No Figma import/export or arbitrary third-party skill installation.",
    "- Any change to the pinned spec requires a new review; a draft after G3 must not replace this handoff.",
    "",
    "## Implementation ticket",
    "",
    ticket
      ? `Created exactly one ticket: **${ticket.title}** (\`${ticket.id}\`).`
      : "The implementation ticket is created as part of this handoff transaction.",
  ].join("\n");

  return {
    kind: "handoff",
    format: "markdown",
    title: `Handoff — ${context.review.title}`,
    body,
    impact:
      direction?.impact ??
      context.chosenDirection?.impact ??
      (direction ? directionImpact(context, direction) : undefined),
    meta: {
      generator: "builtin-v1",
      pinnedSpecVersionId: pinnedSpec.id,
      pinnedSpecVersion: pinnedSpec.version,
      directionId: direction?.id ?? null,
      ticketId: ticket?.id ?? null,
      packId: context.pack?.id ?? null,
    },
  };
}

/**
 * Compile the fixed artifact for one stage.
 *
 * v1 uses the built-in compiler so the loop is deterministic and testable. The
 * selected harness and the exact prompt are recorded on every version for
 * provenance; executing the prompt through the harness adapter is a follow-up
 * capability, not something this flow pretends already happened.
 */
export function compileDesignArtifact(context: DesignStageContext): DesignArtifact {
  switch (context.stage) {
    case "brief":
      return briefArtifact(context);
    case "critique":
      return critiqueArtifact(context);
    case "directions":
      return directionsArtifact(context);
    case "spec":
      return specArtifact(context);
    case "handoff":
      throw new Error("Handoff needs the pinned spec and ticket context; use compileDesignHandoff");
  }
}

export function compileDesignHandoff(
  context: DesignStageContext,
  pinnedSpec: DesignVersionView,
  direction: DesignDirectionVariant | null,
  ticket: { id: string; title: string } | null,
): DesignArtifact {
  return handoffArtifact(context, pinnedSpec, direction, ticket);
}
