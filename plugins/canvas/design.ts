import { z } from "zod";

/*
 * A design frame's element tree: the screen as editable elements, the way a
 * Figma or Framer frame is built, rather than a page or a picture. The app
 * draws it natively at any zoom, and the user and the agent select and change
 * single elements with the node operations.
 *
 * - Four element types. A `box` is a container with auto-layout (a column,
 *   a row, or free placement by x/y), padding, gap, alignment, fill, stroke,
 *   radius and shadow. `text`, `image` and `icon` are the leaves.
 * - A `role` says what an element is in the interface (a button, an input,
 *   a card, the navigation…), so buttons and inputs are boxes built from the
 *   same primitives and the design rules know what they are checking.
 * - Sizes are a number of points, "hug" (fit the content) or "fill" (take
 *   the parent's space on that axis). Colours are a token name from
 *   `DESIGN_TOKENS` or a hex colour; text takes a style from the type scale.
 */

export const NODE_TYPES = ["box", "text", "image", "icon"] as const;
export const NODE_ROLES = [
  "screen", "section", "header", "footer", "nav", "sidebar", "toolbar", "card", "list", "listItem", "grid",
  "heading", "paragraph", "label", "link", "button", "iconButton", "input", "textarea", "select", "checkbox",
  "radio", "toggle", "slider", "tabs", "tab", "badge", "chip", "avatar", "divider", "image", "icon",
  "dialog", "menu", "menuItem", "toast", "tooltip", "table", "row", "cell", "progress", "spacer",
] as const;
/** Which edges a stroke draws: all, one, or a pair (`x` left and right, `y` top and bottom). */
export const STROKE_SIDES = ["all", "top", "right", "bottom", "left", "x", "y"] as const;
export const TEXT_STYLES = ["display", "title", "heading", "subheading", "body", "label", "caption"] as const;

/** The default screen size of a design frame: the app's 1280×960 window. */
export const DESIGN_SIZE = { width: 1280, height: 960 };
export const MAX_NODES = 1_500;
export const MAX_DEPTH = 24;
export const MAX_NODE_TEXT = 2_000;

/**
 * The design system the canvas's design frames use: colour roles, the type
 * scale, the spacing grid, radii and target sizes. The app draws token names
 * with these and checks designs against them; the agent is told them.
 */
export const DESIGN_TOKENS = {
  colors: {
    background: "#f6f7f9",
    surface: "#ffffff",
    surfaceAlt: "#eef1f5",
    text: "#141a24",
    muted: "#596273",
    border: "#d9dee6",
    primary: "#2f54d4",
    onPrimary: "#ffffff",
    accent: "#7a4ef0",
    danger: "#c4323a",
    success: "#1d8248",
    warning: "#a8670e",
  },
  /** Size, line height and weight of each text style. */
  type: {
    display: { size: 40, lineHeight: 48, weight: 700 },
    title: { size: 28, lineHeight: 36, weight: 700 },
    heading: { size: 20, lineHeight: 28, weight: 600 },
    subheading: { size: 16, lineHeight: 24, weight: 600 },
    body: { size: 15, lineHeight: 22, weight: 400 },
    label: { size: 13, lineHeight: 18, weight: 500 },
    caption: { size: 12, lineHeight: 16, weight: 400 },
  },
  /** Spacing, padding and gaps sit on this grid. */
  grid: 4,
  radius: { sm: 4, md: 8, lg: 12, full: 999 },
  /** The smallest a pointer target (a button, input, link…) may be, in points. */
  minTarget: 24,
  /** WCAG AA contrast for body text, and for large text (24pt, or 18.66pt bold). */
  contrast: { body: 4.5, large: 3 },
};
export type DesignTokens = typeof DESIGN_TOKENS;

const nodeId = z.string().trim().min(1).max(64).regex(/^[A-Za-z0-9_.:-]+$/, "Use letters, digits, '.', '_', ':' or '-'");
const colour = z
  .string()
  .trim()
  .max(40)
  .regex(/^(#[0-9a-fA-F]{3,8}|[A-Za-z][A-Za-z0-9]*|transparent)$/, "Use a token name or a hex colour");
const length = z.union([z.number().finite().min(0).max(10_000), z.enum(["hug", "fill"])]);
const spacing = z.number().finite().min(0).max(1_000);
const position = z.number().finite().min(-10_000).max(10_000);

/** Every property an element may carry; which apply depends on its type. */
export const nodeProps = {
  name: z.string().trim().max(80).optional(),
  role: z.enum(NODE_ROLES).optional(),
  hidden: z.boolean().optional(),
  opacity: z.number().min(0).max(1).optional(),
  width: length.optional(),
  height: length.optional(),
  /** Placement inside a box whose layout is "free". */
  x: position.optional(),
  y: position.optional(),
  layout: z.enum(["column", "row", "free"]).optional(),
  gap: spacing.optional(),
  /** CSS order: all, [vertical, horizontal] or [top, right, bottom, left]. */
  padding: z.union([spacing, z.array(spacing).min(1).max(4)]).optional(),
  align: z.enum(["start", "center", "end"]).optional(),
  justify: z.enum(["start", "center", "end", "between"]).optional(),
  fill: colour.optional(),
  stroke: colour.optional(),
  strokeWidth: z.number().min(0).max(50).optional(),
  strokeSides: z.enum(STROKE_SIDES).optional(),
  radius: z.number().min(0).max(999).optional(),
  shadow: z.enum(["none", "sm", "md", "lg"]).optional(),
  clip: z.boolean().optional(),
  text: z.string().max(MAX_NODE_TEXT).optional(),
  textStyle: z.enum(TEXT_STYLES).optional(),
  fontSize: z.number().min(4).max(400).optional(),
  fontWeight: z.number().int().min(100).max(900).optional(),
  lineHeight: z.number().min(4).max(600).optional(),
  color: colour.optional(),
  textAlign: z.enum(["start", "center", "end"]).optional(),
  src: z.string().max(2_000_000).optional(),
  alt: z.string().max(200).optional(),
  fit: z.enum(["cover", "contain"]).optional(),
  icon: z.string().trim().max(40).optional(),
};

export interface DesignNode {
  id?: string;
  type: (typeof NODE_TYPES)[number];
  children?: DesignNode[];
  [key: string]: unknown;
}

export const DesignNode: z.ZodType<DesignNode> = z.lazy(() =>
  z.object({
    id: nodeId.optional(),
    type: z.enum(NODE_TYPES),
    ...nodeProps,
    children: z.array(DesignNode).max(500).optional(),
  }),
) as z.ZodType<DesignNode>;

/** What `node.update` may change: any property, `null` to clear it. */
export const NodeChanges = z
  .object(Object.fromEntries(Object.entries(nodeProps).map(([key, schema]) => [key, schema.unwrap().nullable().optional()])) as {
    [K in keyof typeof nodeProps]: z.ZodOptional<z.ZodNullable<ReturnType<(typeof nodeProps)[K]["unwrap"]>>>;
  })
  .strict();
export type NodeChanges = z.infer<typeof NodeChanges>;

export class DesignError extends Error {}

/** Every element of a tree, parents before children. */
export function walk(root: DesignNode, visit: (node: DesignNode, parent: DesignNode | null, depth: number) => void) {
  const go = (node: DesignNode, parent: DesignNode | null, depth: number) => {
    visit(node, parent, depth);
    for (const child of node.children ?? []) go(child, node, depth + 1);
  };
  go(root, null, 0);
}

/**
 * Give every element an id unique in its tree, keeping the ones it has, and
 * check the tree's size and depth. `taken` holds ids already used by a tree
 * the elements are added to.
 */
export function normalise(root: DesignNode, taken = new Set<string>()): DesignNode {
  const tree = structuredClone(root);
  let count = 0;
  walk(tree, (node, _parent, depth) => {
    count++;
    if (depth > MAX_DEPTH) throw new DesignError(`A design is at most ${MAX_DEPTH} elements deep.`);
    if (node.id && taken.has(node.id)) throw new DesignError(`The element id "${node.id}" is used twice in the frame.`);
    if (node.id) taken.add(node.id);
    if (node.children && node.type !== "box") throw new DesignError(`Only a box holds other elements; "${node.id ?? node.type}" is a ${node.type}.`);
  });
  if (count > MAX_NODES) throw new DesignError(`A design frame holds at most ${MAX_NODES} elements.`);
  walk(tree, (node) => {
    if (node.id) return;
    const base = String(node.role ?? node.type);
    let n = 1;
    while (taken.has(`${base}_${n}`)) n++;
    node.id = `${base}_${n}`;
    taken.add(node.id);
  });
  return tree;
}

/** A frame's design as stored: an element tree whose root is a box with a fixed screen size. */
export function designRoot(node: DesignNode): DesignNode {
  if (node.type !== "box") throw new DesignError("A design's root element is a box: the screen.");
  const root = normalise(node);
  if (typeof root.width !== "number") root.width = DESIGN_SIZE.width;
  // A page may be any height, or "hug" to be as tall as its content (a scrolling page).
  if (typeof root.height !== "number" && root.height !== "hug") root.height = DESIGN_SIZE.height;
  return root;
}

function ids(root: DesignNode): Set<string> {
  const found = new Set<string>();
  walk(root, (node) => node.id && found.add(node.id));
  return found;
}

function find(root: DesignNode, id: string): { node: DesignNode; parent: DesignNode | null } {
  let found: { node: DesignNode; parent: DesignNode | null } | null = null;
  walk(root, (node, parent) => {
    if (!found && node.id === id) found = { node, parent };
  });
  if (!found) throw new DesignError(`The frame has no element "${id}".`);
  return found;
}

/** Add `node` (and its children) into `parent` at `index`, or last. */
export function addNode(root: DesignNode, parent: string, node: DesignNode, index?: number): DesignNode {
  const tree = structuredClone(root);
  const target = find(tree, parent).node;
  if (target.type !== "box") throw new DesignError(`Elements go into a box; "${parent}" is a ${target.type}.`);
  const added = normalise(node, ids(tree));
  const children = (target.children ??= []);
  children.splice(index === undefined ? children.length : Math.max(0, Math.min(index, children.length)), 0, added);
  countCheck(tree);
  return tree;
}

/** Change an element's properties; `null` clears one. */
export function updateNode(root: DesignNode, id: string, changes: NodeChanges): DesignNode {
  const tree = structuredClone(root);
  const { node, parent } = find(tree, id);
  for (const [key, value] of Object.entries(changes)) {
    if (value === undefined) continue;
    if (value === null) delete node[key];
    else node[key] = value;
  }
  if (!parent) designRoot(node);
  return tree;
}

export function removeNode(root: DesignNode, id: string): DesignNode {
  const tree = structuredClone(root);
  const { node, parent } = find(tree, id);
  if (!parent) throw new DesignError("The screen itself cannot be removed; remove the frame instead.");
  parent.children!.splice(parent.children!.indexOf(node), 1);
  return tree;
}

/** Move an element into `parent` at `index` (or last), keeping its children. */
export function moveNode(root: DesignNode, id: string, parent: string, index?: number): DesignNode {
  const tree = structuredClone(root);
  const { node, parent: from } = find(tree, id);
  if (!from) throw new DesignError("The screen itself cannot be moved.");
  let inside = false;
  walk(node, (candidate) => (inside ||= candidate.id === parent));
  if (inside) throw new DesignError("An element cannot be moved into itself.");
  const target = find(tree, parent).node;
  if (target.type !== "box") throw new DesignError(`Elements go into a box; "${parent}" is a ${target.type}.`);
  from.children!.splice(from.children!.indexOf(node), 1);
  const children = (target.children ??= []);
  children.splice(index === undefined ? children.length : Math.max(0, Math.min(index, children.length)), 0, node);
  return tree;
}

function countCheck(root: DesignNode) {
  let count = 0;
  walk(root, () => count++);
  if (count > MAX_NODES) throw new DesignError(`A design frame holds at most ${MAX_NODES} elements.`);
}

/** The element model, worded once for the agent's instructions and the tools' usage. */
export const DESIGN_GUIDE = [
  `Design frames (kind "design") are screens built from elements, drawn natively and editable one element at a time; prefer them to HTML. A frame's design is its root element: a box with width and height (default ${DESIGN_SIZE.width}×${DESIGN_SIZE.height}). Any width is fine if you keep it the same across screens; make a long page as tall as the whole scrollable page (or height "hug"), the canvas stretches the frame to show all of it.`,
  `An element is {id, type:"box"|"text"|"image"|"icon", role?, name?, …props, children? (boxes only)}. Box: layout "column"|"row"|"free" (free places children by x,y), gap, padding (n | [v,h] | [t,r,b,l]), align (cross axis) and justify ("start"|"center"|"end"|"between"), fill, stroke, strokeWidth, strokeSides (${STROKE_SIDES.join("|")}: a divider line or a tab underline is a stroke on one side), radius, shadow "sm"|"md"|"lg", clip. Text: text, textStyle (${TEXT_STYLES.join("|")}), or fontSize/fontWeight/lineHeight, color, textAlign. Image: src (URL or data URI), alt, fit. Icon: icon (a name such as search, plus, close, check, menu, user, settings, arrow-right, arrow-up, caret-down, dot, refresh, branch), color.`,
  `width and height are points, "hug" or "fill"; in a column, children fill its width unless given one. role says what an element is (${NODE_ROLES.slice(0, 24).join(", ")}…): build a button as a box with role "button" holding a text, an input as a box with role "input" holding placeholder text.`,
  `Colours are a token (${Object.keys(DESIGN_TOKENS.colors).join(", ")}) or hex. Keep spacing on the ${DESIGN_TOKENS.grid}pt grid, text on the type scale, contrast at WCAG AA and targets at least ${DESIGN_TOKENS.minTarget}pt; the Canvas view flags what breaks these rules.`,
  "Change single elements with node.add, node.update, node.move and node.remove rather than resending the whole design.",
].join(" ");
