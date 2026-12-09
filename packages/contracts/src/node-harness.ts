/*
 * The harness a workflow plugin step (Review, Discovery, …) runs its agent
 * turns on. The workflow screen saves the user's choice on the node
 * (`node.harness`); a node without one uses the project worker default
 * (`planning.workerAdapter` / `planning.workerModel`), else the project's
 * default harness. Nothing else is guessed: with none of the three the step
 * has no harness and says so. The editor shows the same answer this returns.
 */


/** Where a step's harness came from: its own choice, the project worker default, or the project's default harness. */
export type NodeHarnessSource = "node" | "worker" | "project";

export interface NodeHarnessChoice {
  adapter: string;
  /** Null leaves the model to the project's saved model, then the harness default. */
  model: string | null;
  /** Null is the project's assigned account for the harness. */
  profileId: string | null;
  source: NodeHarnessSource;
}
