/**
 * Slugs are persisted tab/project identifiers and branch fragments, so they are
 * deliberately lossy and bounded rather than a reversible encoding.
 */
export function slugify(input: string): string {
  return (
    input
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 40) || "work"
  );
}

/** Deterministic, unique-enough slug for an imported repository. */
export function projectSlug(name: string, organization: string | null): string {
  return slugify(organization ? `${name}-${organization}` : name);
}
