import type { DesignArtifact, DesignStage } from "@autopilot/contracts";

type DesignArtifactFormat = DesignArtifact["format"];

/** Only an html-prototype spec is HTML; every other stage writes markdown. */
export function expectedArtifactFormat(stage: DesignStage, mode: string): DesignArtifactFormat {
  return stage === "spec" && mode === "html-prototype" ? "html" : "markdown";
}

const impact = {
  reuse: ["<component, token or convention named in the grounding pack>"],
  change: ["<existing element this changes>"],
  add: [],
};

const annotation = (id: string, target: string, note: string) => ({ id, target, note });

/** A filled-in example of the JSON a stage must write; every key shown is one the run needs. */
export function designArtifactTemplate(stage: DesignStage, format: DesignArtifactFormat): Record<string, unknown> {
  const base = {
    kind: stage,
    format,
    title: "<short title>",
    body: format === "html" ? "<!doctype html><html>…self-contained prototype…</html>" : "<the full stage write-up in markdown>",
  };
  if (stage === "directions") {
    return {
      ...base,
      directions: [{
        id: "d1",
        name: "<direction name>",
        summary: "<one-sentence premise>",
        tradeoffs: ["<tradeoff>", "<tradeoff>"],
        bestFor: "<the user or situation this fits best>",
        impact,
      }],
      options: [{
        id: "d1",
        name: "<same name as the direction>",
        summary: "<one sentence>",
        html: "<!doctype html><html>…self-contained preview…</html>",
        annotations: [annotation("a1", "<element or region>", "<what it does and why>")],
        impact,
      }],
    };
  }
  if (format === "html") {
    return {
      ...base,
      annotations: [
        annotation("flow", "<screen or region>", "<layout and interaction>"),
        annotation("states", "<screen or region>", "<empty, loading, error and long-content behaviour>"),
        annotation("acceptance", "<screen or region>", "<testable acceptance criteria>"),
      ],
    };
  }
  return base;
}

/**
 * The output contract appended to a design run's objective: an exact template
 * first, then the rules a template cannot show.
 */
export function designOutputContract(stage: DesignStage, format: DesignArtifactFormat): string {
  const rules = [
    `Write design-artifact.json in your scratch directory with exactly this shape. Replace every <placeholder>; keep every key. kind must be "${stage}" and format must be "${format}".`,
    JSON.stringify(designArtifactTemplate(stage, format), null, 2),
    "Before you stop, re-read design-artifact.json and check it against this list:",
    "- title and body are non-empty strings.",
  ];
  if (stage === "directions") {
    rules.push(
      "- Every direction has id, name, summary, tradeoffs (a list of strings, never one string), bestFor and impact.",
      "- options has one entry per direction with the same id, a name, a summary and a self-contained HTML preview in html. Previews differ in layout and interaction, not just colour.",
      "- Every impact has reuse, change and add lists. reuse names must appear in the grounding pack. A non-empty add needs newPatternJustification saying why the existing patterns are insufficient.",
      "- annotations, on an option or at the top level, is a list of { id, target, note } strings, never an object keyed by section.",
      "- The comparison and recommendation go in body.",
    );
  } else if (format === "html") {
    rules.push(
      "- body is the self-contained HTML prototype. When the reviewer picked a visual option, start from its html.",
      "- annotations is a non-empty list of { id, target, note } strings, never an object keyed by section. It carries the written spec: flow, states, accessibility and acceptance criteria.",
    );
  } else {
    rules.push("- body holds the whole write-up in markdown; there are no other required keys.");
  }
  rules.push("- Do not write grounding or currentState: the platform attaches them from the grounding pack.");
  rules.push("Only when you need the reviewer's decision before you can produce this stage, write the questions object the platform rules describe instead of this artifact.");
  return rules.join("\n");
}
