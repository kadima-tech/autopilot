/*
 * How plugins, their contributions and local ids are named. The workspace
 * (installed plugins and layout) and a project's workflow both name views by
 * these, so the rules exist once. Not re-exported from the index: the
 * schemas that use them are the contract.
 */

import { z } from "zod";

export const PluginId = z
  .string()
  .trim()
  .regex(/^[a-z0-9]+(?:[.-][a-z0-9]+)*$/, "A plugin id is lowercase words joined by dots or dashes")
  .max(80);
export const LocalId = z
  .string()
  .trim()
  .regex(/^[a-z0-9]+(?:[.-][a-z0-9]+)*$/, "An id is lowercase words joined by dots or dashes")
  .max(80);
/** `<plugin id>/<contribution id>`. */
export const ContributionRef = z
  .string()
  .trim()
  .regex(/^[a-z0-9.-]+\/[a-z0-9.-]+$/, "A contribution is named <plugin>/<id>")
  .max(161);
