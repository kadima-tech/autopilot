/**
 * Local mirror of the contracts `ComposerSpec` (design §1). Field names match
 * so the contracts import can replace this file once ChatSpec lands.
 */
export type ComposerPhase = "idle" | "running" | "locked";

export interface ComposerSpec {
  attachments: boolean;
  queueWhileRunning: boolean;
  interrupt: boolean;
  stop: boolean;
  harnessPicker: boolean;
  placeholder: Record<ComposerPhase, string>;
}

export const WORKSTREAM_COMPOSER: ComposerSpec = {
  attachments: true,
  queueWhileRunning: true,
  interrupt: true,
  stop: false,
  harnessPicker: false,
  placeholder: {
    idle: "Message the agent…",
    running: "Steer this run — sent when the current turn ends…",
    locked: "This workstream is read-only.",
  },
};

export const PLANNING_COMPOSER: ComposerSpec = {
  attachments: false,
  queueWhileRunning: false,
  interrupt: false,
  stop: true,
  harnessPicker: true,
  placeholder: {
    idle: "Message the project manager…",
    running: "Message the project manager…",
    locked: "Message the project manager…",
  },
};

export const BREAKOUT_COMPOSER: ComposerSpec = {
  ...PLANNING_COMPOSER,
  placeholder: {
    idle: "Message the breakout agent…",
    running: "Message the breakout agent…",
    locked: "Message the breakout agent…",
  },
};

export const DESIGN_COMPOSER: ComposerSpec = {
  attachments: false,
  queueWhileRunning: false,
  interrupt: false,
  stop: false,
  harnessPicker: true,
  placeholder: {
    idle: "Reply to the design agent — answer a question, add context or ask for another pass…",
    running: "The design agent is working — draft your reply and send it when the stage finishes…",
    locked: "This design is handed off. Start a new design to keep iterating.",
  },
};
