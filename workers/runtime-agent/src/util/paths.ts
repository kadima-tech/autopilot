export function homeDir(): string {
  return process.env.HOME ?? process.env.USERPROFILE ?? "";
}

/** Path equality that ignores separators and trailing slashes, and case except on Linux. */
export function samePath(a: string, b: string): boolean {
  const normalize = (value: string) => {
    const slashed = value.replace(/\\/g, "/").replace(/\/+$/, "");
    return process.platform === "linux" ? slashed : slashed.toLowerCase();
  };
  return normalize(a) === normalize(b);
}
