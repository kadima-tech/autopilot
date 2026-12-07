/**
 * What a forge can say about where a repository is deployed.
 *
 * A forge that records deployments, releases and tags implements
 * `DeploymentSource` on its `RepoProvider` (`deployments`). Environment
 * detection and the deployed-state reading go through the registry and never
 * branch on a forge's name. Everything here is read-only.
 */

export type DeploymentRecordState = "success" | "failure" | "pending" | "inactive";

/** One deployment of a commit to a named environment, as the forge recorded it. */
export interface DeploymentRecord {
  environment: string;
  sha: string;
  ref: string;
  state: DeploymentRecordState;
  createdAt: string;
  url: string | null;
}

export interface RepoWorkflowFile {
  /** `.github/workflows/deploy.yml` */
  path: string;
  content: string;
}

export interface RepoTag {
  name: string;
  sha: string;
  /** When the tagged commit was made; null when the forge did not say. */
  date: string | null;
}

export interface RepoRelease {
  tag: string;
  sha: string | null;
  publishedAt: string | null;
}

/** Everything detection looks at for one repository. Missing signals are empty, never guessed. */
export interface DeploymentSignals {
  defaultBranch: string;
  branches: string[];
  /** Environments the forge knows by name, whether or not anything deployed to them. */
  environments: string[];
  /** Newest first. */
  deployments: DeploymentRecord[];
  workflows: RepoWorkflowFile[];
  /** Newest first. */
  tags: RepoTag[];
  releases: RepoRelease[];
  /** Hosting and deployment config file names found at the repository root. */
  configFiles: string[];
}

export class DeploymentSourceError extends Error {}

export interface DeploymentSource {
  /** Every signal detection reads, in one go. Throws `DeploymentSourceError`. */
  signals(target: string, defaultBranch: string): Promise<DeploymentSignals>;
  /** Deployments, newest first, of one environment or of all of them. Throws `DeploymentSourceError`. */
  deployments(target: string, environment: string | null): Promise<DeploymentRecord[]>;
  /** Tags, newest first by the date of the commit they point at. Throws `DeploymentSourceError`. */
  tags(target: string): Promise<RepoTag[]>;
  /** The head commit of a branch, or null when the branch does not exist. */
  branchHead(target: string, branch: string): Promise<{ sha: string; date: string | null } | null>;
}

/** Hosting and deploy config a repository's root can carry, by file name. */
export const HOSTING_CONFIG_FILES: Record<string, string> = {
  "vercel.json": "Vercel",
  "netlify.toml": "Netlify",
  "fly.toml": "Fly.io",
  "firebase.json": "Firebase Hosting",
  "render.yaml": "Render",
  "railway.json": "Railway",
  "railway.toml": "Railway",
  "wrangler.toml": "Cloudflare Workers",
  "app.yaml": "Google App Engine",
  "serverless.yml": "Serverless Framework",
  "Procfile": "Heroku",
  "amplify.yml": "AWS Amplify",
};
