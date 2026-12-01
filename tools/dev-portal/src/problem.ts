/** Something a check found wrong, with where to fix it. */
export interface Problem {
  file: string;
  line?: number;
  message: string;
  /** Which check found it; the tests report each check on its own. */
  check?: string;
}

export function formatProblem(problem: Problem): string {
  return `${problem.file}${problem.line ? `:${problem.line}` : ""}: ${problem.message}`;
}

export function tagged(check: string, problems: Problem[]): Problem[] {
  return problems.map((problem) => ({ ...problem, check: problem.check ?? check }));
}
