import { parseImageOutput, type ImageOutput } from "@autopilot/contracts";

/** The subset of a stored event this module needs; keeps it pure and testable. */
export interface ImageEventRow {
  type: string;
  payload: unknown;
}

function parsePayload(value: unknown): Record<string, unknown> {
  if (value == null) return {};
  if (typeof value === "string") {
    try {
      const parsed = JSON.parse(value);
      return parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>) : {};
    } catch {
      return {};
    }
  }
  return typeof value === "object" ? (value as Record<string, unknown>) : {};
}

/**
 * The images a run published, in the order they were captured.
 *
 * `run.completed` carries this list so the completed task can show the visual
 * result without replaying the whole activity feed. Building it from the
 * `agent.image` events keeps the image bytes in one place (the attachment table)
 * and makes the list derivable on a projection rebuild.
 *
 * Duplicates and malformed references are dropped: a broken screenshot must not
 * stop a completed run from being rendered.
 */
export function imagesFromEvents(events: ImageEventRow[]): ImageOutput[] {
  const seen = new Set<string>();
  const images: ImageOutput[] = [];

  for (const event of events) {
    if (event.type !== "agent.image") continue;
    const payload = parsePayload(event.payload);
    const image = parseImageOutput(payload.image);
    if (!image || seen.has(image.id)) continue;
    seen.add(image.id);
    images.push(image);
  }

  return images;
}
