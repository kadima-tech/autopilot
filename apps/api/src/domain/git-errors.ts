/**
 * Git's own words when a forge refuses the credential or the repository.
 *
 * Kept apart from the repository manager so the provider registry can classify
 * a run failure without importing the git layer (and creating a cycle).
 */
export function forgeRefused(gitError: string): boolean {
  return /repository not found|authentication failed|could not read (username|password)|permission denied \(|access denied|error: 40[13]\b|invalid username or password/i.test(
    gitError,
  );
}
