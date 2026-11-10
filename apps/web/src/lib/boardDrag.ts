/**
 * Shared drag identity for the planning board.
 *
 * A planning card is not the only draggable thing in the workbench: project
 * tabs use `text/plain`, and files/images use their own native drag data. The
 * board therefore writes a private MIME type and reads it back before treating
 * a drop as a card move. Keeping the read/write rules here means the full board
 * and the project context pane cannot drift apart.
 */
export const BOARD_TASK_MIME = "application/x-autopilot-task";

export interface BoardTaskTransfer {
  getData(format: string): string;
  /** `DataTransfer.types` is array-like; tests can use a plain array. */
  types?: readonly string[];
}

function transferTypes(transfer: BoardTaskTransfer): readonly string[] {
  return transfer.types ?? [];
}

/** True when the drag was started by a planning card, not a tab or a file. */
export function isBoardTaskTransfer(transfer: BoardTaskTransfer | null | undefined): boolean {
  return Boolean(transfer && transferTypes(transfer).includes(BOARD_TASK_MIME));
}

/**
 * Resolve the moving card id.
 *
 * Some browsers hide `DataTransfer` payloads during dragover and a synthetic
 * drop (or a browser that drops the custom type) can arrive without readable
 * data. The caller passes the id remembered on dragstart as the fallback, so a
 * valid drop never depends on `getData` alone.
 */
export function draggedTaskId(
  transfer: BoardTaskTransfer | null | undefined,
  fallback: string | null = null,
): string | null {
  if (!transfer) return fallback;
  const id = transfer.getData(BOARD_TASK_MIME) || transfer.getData("text/plain");
  return id || fallback;
}
