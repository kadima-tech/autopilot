import { z } from "zod";

/**
 * Configuration requested from the conversation.
 *
 * A project-scoped value belongs to the project that asked for it. A user may
 * deliberately choose account scope to share the value with every project on
 * the install. The value itself is never part of this contract: only the
 * request metadata, the presence indicator and the scope.
 */
export const ConfigurationScope = z.enum(["project", "account"]);
export type ConfigurationScope = z.infer<typeof ConfigurationScope>;

export const CONFIGURATION_STATUSES = ["pending", "set", "revoked"] as const;
export const ConfigurationStatus = z.enum(CONFIGURATION_STATUSES);
export type ConfigurationStatus = z.infer<typeof ConfigurationStatus>;

/** The longest value the protected reply accepts. Secrets should be short. */
export const MAX_CONFIGURATION_VALUE = 16 * 1024;

export interface ConfigurationRequestView {
  id: string;
  projectId: string;
  conversationId: string;
  /** Stable storage key chosen by the requesting agent. */
  key: string;
  name: string;
  purpose: string;
  /** Human-readable destination shown before the value is entered. */
  destination: string;
  /** Mask the input; true for API keys and tokens. */
  secret: boolean;
  /** The work is blocked until this is set. */
  required: boolean;
  requestedScope: ConfigurationScope;
  status: ConfigurationStatus;
  /** Where the stored value actually lives; null while unset. */
  valueScope: ConfigurationScope | null;
  setBy: string | null;
  setAt: string | null;
  createdAt: string;
  updatedAt: string;
}

/** The agent-facing result: presence and scope, never the value. */
export interface ConfigurationRequestResult {
  requestId: string;
  key: string;
  name: string;
  configured: boolean;
  scope: ConfigurationScope;
  status: ConfigurationStatus;
  required: boolean;
  /** True when this call created the request instead of returning an existing one. */
  created: boolean;
}
