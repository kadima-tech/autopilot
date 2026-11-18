/**
 * A command line from a project's playbook, run without a shell.
 *
 * The control plane (screenshots for design grounding) and a runtime (a
 * reviewer's test, run and capture) read the same text the same way, so the
 * splitting and the placeholders exist once.
 */

/** Split a command line into arguments, honouring single and double quotes. */
export function splitCommandLine(line: string): string[] {
  return [...line.matchAll(/"([^"]*)"|'([^']*)'|(\S+)/g)].map((match) => match[1] ?? match[2] ?? match[3] ?? "");
}

/** Replace each `{name}` placeholder in every argument; an unnamed placeholder stays as written. */
export function fillCommandPlaceholders(argv: string[], values: Record<string, string>): string[] {
  return argv.map((arg) => arg.replace(/\{(\w+)\}/g, (whole, name: string) => values[name] ?? whole));
}
