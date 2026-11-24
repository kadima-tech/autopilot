/**
 * Match a repo-relative path against a glob.
 *
 * `**` crosses directories, including matching none. `*` stays inside one
 * path segment. Patterns are written with `/`. A path that escapes its
 * directory (`..`) never matches, so the classifier can treat it on its own.
 */
export function pathMatches(pattern: string, filePath: string): boolean {
  const path = segments(filePath);
  if (path.includes("..")) return false;
  return match(segments(pattern), path);
}

function segments(value: string): string[] {
  return value
    .replace(/\\/g, "/")
    .replace(/^\.\//, "")
    .replace(/^\/+/, "")
    .split("/")
    .filter((part) => part.length > 0);
}

function match(pattern: string[], path: string[]): boolean {
  if (pattern.length === 0) return path.length === 0;
  if (pattern[0] === "**") {
    if (match(pattern.slice(1), path)) return true;
    if (path.length === 0) return false;
    return match(pattern, path.slice(1));
  }
  if (path.length === 0) return false;
  if (!segmentMatches(pattern[0]!, path[0]!)) return false;
  return match(pattern.slice(1), path.slice(1));
}

function segmentMatches(pattern: string, segment: string): boolean {
  let i = 0;
  let j = 0;
  let star = -1;
  let mark = -1;
  while (j < segment.length) {
    if (i < pattern.length && (pattern[i] === "?" || pattern[i] === segment[j])) {
      i += 1;
      j += 1;
      continue;
    }
    if (i < pattern.length && pattern[i] === "*") {
      star = i;
      mark = j;
      i += 1;
      continue;
    }
    if (star !== -1) {
      i = star + 1;
      mark += 1;
      j = mark;
      continue;
    }
    return false;
  }
  while (i < pattern.length && pattern[i] === "*") i += 1;
  return i === pattern.length;
}
