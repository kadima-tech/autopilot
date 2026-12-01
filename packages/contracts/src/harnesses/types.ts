/*
 * What a harness is, declared once.
 *
 * Each harness has one module in this folder that exports a
 * `HarnessDefinition`. Everything the API, the worker and the native app need
 * to know about the harness as data lives there: how to find and install it,
 * the settings it accepts, where it keeps its config, how an account signs in
 * and how that account is billed, and what it can do for design. Code that is
 * not data (driving the CLI, reading its usage) lives in the worker's module
 * for the same harness. Nothing outside those two places names a harness.
 *
 * Only types are imported here, so the definitions carry no runtime
 * dependency on the rest of the contracts package.
 */

import type { BillingMode } from "../credential-broker";
import type { DesignHarnessNeed, DesignOutputMode } from "../design-review";
import type { HarnessSpec } from "../index";

/** Where the harness keeps its config, for detection and per-run profiles. */
export interface HarnessConfigLayout {
  /** Directories under the home directory to look for (`~/.claude`, …). */
  dirs: string[];
  /** Single files next to them (`~/.claude.json`). */
  files?: string[];
  /** The variable that points the CLI at another config directory. */
  configDirEnv: string | null;
  /** A nested layout (XDG_CONFIG_HOME/opencode) names its subdirectory. */
  subdir: string | null;
  /**
   * What an imported profile captures: an allowlist of behaviour-changing
   * files and folders, never transcripts or credentials. Absent: nothing.
   */
  profileFiles?: { files: string[]; dirs: string[] };
  /**
   * Files that are the CLI's own refresh-token login. They are never copied
   * into a profile or a run: a headless run cannot renew them.
   */
  loginFiles?: string[];
}

/** The CLI's own interactive sign-in on one machine (`claude /login`). */
export interface HarnessLocalLogin {
  command: string;
  /** The variable that scopes the login to one config directory. */
  homeEnv: string;
}

/**
 * Read a value out of a vendor login file.
 *
 * A path is dot-separated keys (`tokens.refresh_token`). `*` matches the first
 * entry of an object (Grok keys its login by issuer). `jwt:<path>#<claim>`
 * decodes the JWT at `<path>` and reads `<claim>`, which may itself contain
 * dots inside a quoted key: `jwt:tokens.id_token#"https://api.openai.com/auth".chatgpt_plan_type`.
 * A list is tried in order; the first non-empty string wins.
 */
export type LoginFieldPaths = string[];

/**
 * How Autopilot obtains a credential for this method without touching the
 * machine's own login: run the vendor CLI in a private throwaway home, then
 * read the result.
 */
export interface HarnessSignInSpec {
  /** argv; the first entry is the harness binary, resolved like detection. */
  command: string[];
  /** Variable that points the CLI at the throwaway home (`CODEX_HOME`, `HOME`). */
  homeEnv: string;
  /** The login file the CLI writes, relative to that home. */
  loginFile?: string;
  /** Where the credential and its identity live in the login file. */
  fields?: {
    secret: LoginFieldPaths;
    accountId: LoginFieldPaths;
    email?: LoginFieldPaths;
    plan?: LoginFieldPaths;
  };
  /** For a CLI that prints the credential instead: a regular expression over its output. */
  outputPattern?: string;
  /** The CLI needs a terminal (it draws an interactive prompt). */
  terminal?: boolean;
  /**
   * A device-code sign-in: a regular expression over the CLI's output that
   * finds the page where the user approves it (the code is in the URL or
   * printed beside it). The app opens that page and shows the code; the CLI
   * needs no browser or terminal of its own, so it suits headless machines.
   */
  verificationUrlPattern?: string;
}

/** The public OAuth client the broker refreshes with (the CLI's own client). */
export interface HarnessBrokerProvider {
  tokenEndpoint: string;
  clientId: string;
  scope: string | null;
  /** Where a refreshed id token says which account and plan it is for: a claim holding an object with these keys. */
  identity?: { claim: string; accountId: string; planType: string };
}

/**
 * One way an account for this harness can be added.
 *
 * `vault` stores a token or key that a run receives as `envVar`. `broker`
 * stores a refresh lineage the control plane refreshes; runs receive short
 * access tokens through a lease capability.
 */
export interface HarnessCredentialMethod {
  /** Stable id (`claude-subscription`, `openai-api-key`). */
  id: string;
  /** What the Add account list calls it ("Claude subscription"). */
  label: string;
  /** One sentence under the label. */
  description: string;
  billing: BillingMode;
  storage: "vault" | "broker";
  /** Vault credential kind; the storage key for `vault` methods. */
  kind?: string;
  /** The variable a run receives (vault methods). */
  envVar?: string;
  /** Field hints for pasting the value. */
  fieldLabel?: string;
  placeholder?: string;
  help?: string;
  maxLength?: number;
  /** Automatic sign-in, when the CLI can produce the credential itself. */
  signIn?: HarnessSignInSpec;
  /** Broker methods: the vendor client to refresh with. */
  broker?: HarnessBrokerProvider;
}

export interface HarnessDesignCapability {
  modes: DesignOutputMode[];
  needs: DesignHarnessNeed[];
}

export interface HarnessDefinition extends HarnessSpec {
  /** Where it sits in the catalog; lower comes first, and one without it comes after those with. */
  catalogOrder?: number;
  /** Other names for this harness in imported data (Conductor's `agent_type`). */
  aliases?: string[];
  /** Short vendor-facing name for labels ("Codex" where `name` is "Codex CLI"). */
  shortName?: string;
  configLayout?: HarnessConfigLayout;
  localLogin?: HarnessLocalLogin;
  /** Ways to add an account, in the order Add account lists them. */
  credentials?: HarnessCredentialMethod[];
  /** Design surfaces this harness can produce. Absent: none. */
  design?: HarnessDesignCapability;
  /** Position in the default chat fallback order; lower first. Absent: catalog order after ranked ones. */
  fallbackRank?: number;
  /** Its worker half can give a run the project's MCP servers, so a project can grant them to it. */
  mcpServers?: boolean;
}
