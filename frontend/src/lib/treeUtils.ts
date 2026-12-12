import type { OpEntry } from './types';

/** Fixed height of every tree row in px: must match .tree-dir/.tree-row/.tree-gap in TreePanel.svelte. */
export const ROW_HEIGHT = 22;

/** A plan op carrying its precomputed {@link pathKey}. */
export type PlanOp = OpEntry & { key: string };

export type DisplayRow =
  | { rowType: 'dir'; path: string; key: string; name: string; depth: number }
  | { rowType: 'op'; path: string; key: string; name: string; depth: number; op: PlanOp };

export type MergedRow = { src: DisplayRow | null; dst: DisplayRow | null };

/**
 * Sort key that orders a directory immediately before its own children.
 *
 * Plain string comparison puts `a/b.txt` before `a/b/x.txt` (because '.' 0x2E
 * sorts below '/' 0x2F), but `buildDisplayRows` emits the `a/b` directory row
 * only when it reaches `a/b/x.txt`: so the emitted rows come out as
 * `a`, `a/b.txt`, `a/b`, ... which is not ascending. `mergeRows` is a merge join
 * and silently misaligns the two panels when its input is unsorted.
 *
 * Replacing the separator with NUL (below every printable character) makes a
 * directory sort before anything else sharing its stem, so the rows
 * `buildDisplayRows` emits are ascending by construction.
 */
export function pathKey(p: string): string {
  return p.replace(/[\\/]/g, '\x00');
}

/**
 * Decorate each op with its path key and sort by it: one key computation per
 * op instead of two per comparison (a 100k-op plan used to run millions of
 * regex replaces inside the comparator).
 */
export function sortOps(ops: OpEntry[]): PlanOp[] {
  const keyed: PlanOp[] = ops.map(op => ({ ...op, key: pathKey(op.rel_path) }));
  keyed.sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
  return keyed;
}

/** Directory part of a DST-relative path; null for one directly in DST, which has no row. */
export function parentDir(relPath: string): string | null {
  const p = relPath.replace(/\\/g, '/');
  const cut = p.lastIndexOf('/');
  return cut > 0 ? p.slice(0, cut) : null;
}

/** Stable identity of a row within one panel: a dir row and a dir-rename op row can share a path. */
export function rowId(row: DisplayRow): string {
  return `${row.rowType}:${row.path}`;
}

/**
 * How much of one op a panel shows: its own row (with its directory rows),
 * only its directory rows, or nothing at all.
 *
 * `'dirs'` is for an op that has just finished: its row is gone, but it keeps
 * its directory row in place while that directory is marked active. Without
 * it, the batch that finishes a directory's last pending ops would remove the
 * very row the marker is meant to light, in the same tick that lights it.
 */
export type OpVisibility = 'row' | 'dirs' | 'none';

const SHOW_ROW = (): OpVisibility => 'row';

/**
 * Build the flat list of rows to display in one tree panel.
 *
 * Assumes `ops` is sorted by key (see {@link sortOps}). The algorithm is a
 * single linear pass: it tracks the deepest collapsed ancestor seen so far and
 * skips every subsequent op whose key starts with that prefix: no per-file
 * O(depth^2) ancestor scans needed.
 */
export function buildDisplayRows(
  ops: PlanOp[],
  collapsedSet: Set<string>,
  visibility: (op: PlanOp) => OpVisibility = SHOW_ROW,
): DisplayRow[] {
  const rows: DisplayRow[] = [];
  const seenDirs = new Set<string>();
  let collapsedKey: string | null = null;

  for (const op of ops) {
    // First, and before any string work: late in a run most ops are done.
    const shown = visibility(op);
    if (shown === 'none') continue;

    // The key is the path split on NUL: separators are already normalised.
    const parts = op.key.split('\x00').filter(Boolean);
    if (parts.length === 0) continue;

    // If we're inside a collapsed subtree, skip until we exit it.
    if (collapsedKey !== null) {
      if (op.key.startsWith(collapsedKey + '\x00')) continue;
      collapsedKey = null;
    }

    // Emit ancestor directory rows; stop (and record the prefix) at the first
    // collapsed ancestor. Because ops are sorted, every op under that prefix
    // will be contiguous and skipped by the check above.
    let dirPath = '';
    let dirKey = '';
    let hitCollapsed = false;
    for (let i = 0; i < parts.length - 1; i++) {
      dirPath = i === 0 ? parts[0] : dirPath + '/' + parts[i];
      dirKey = i === 0 ? parts[0] : dirKey + '\x00' + parts[i];
      if (!seenDirs.has(dirPath)) {
        seenDirs.add(dirPath);
        rows.push({ rowType: 'dir', path: dirPath, key: dirKey, name: parts[i], depth: i });
      }
      if (collapsedSet.has(dirPath)) {
        collapsedKey = dirKey;
        hitCollapsed = true;
        break;
      }
    }

    if (!hitCollapsed && shown === 'row') {
      rows.push({
        rowType: 'op',
        path: op.rel_path,
        key: op.key,
        name: parts[parts.length - 1],
        depth: parts.length - 1,
        op,
      });
    }
  }

  return rows;
}

/**
 * The directories to collapse so the tree shows `levels` folder levels: every
 * directory at depth `levels - 1` or deeper (a top-level folder is depth 0).
 * Collapsing the deeper ones too means a folder opened by hand shows its own
 * subfolders still closed. 0 collapses nothing.
 *
 * The paths match {@link DisplayRow}'s `path`. Ops are sorted by key, so the
 * many files of one folder arrive together and only the first one does any
 * work.
 */
export function collapsedBeyond(ops: PlanOp[], levels: number): Set<string> {
  const collapsed = new Set<string>();
  if (levels <= 0) return collapsed;
  let lastParent: string | null = null;
  for (const op of ops) {
    const cut = op.key.lastIndexOf('\x00');
    if (cut <= 0) continue; // directly in the root: no folder above it
    const parentKey = op.key.slice(0, cut);
    if (parentKey === lastParent) continue;
    lastParent = parentKey;
    const parts = parentKey.split('\x00').filter(Boolean);
    let dir = '';
    for (let i = 0; i < parts.length; i++) {
      dir = i === 0 ? parts[0] : dir + '/' + parts[i];
      if (i >= levels - 1) collapsed.add(dir);
    }
  }
  return collapsed;
}

/**
 * Index of the merged row that shows directory `dir` in either panel: its own
 * row, or the nearest ancestor's when a collapsed ancestor hides it. -1 when
 * no row shows any of them.
 */
export function dirRowIndex(rows: MergedRow[], dir: string): number {
  // Rank 0 is the directory itself, 1 its parent, and so on up.
  const rank = new Map<string, number>();
  for (let d: string | null = dir; d !== null; d = parentDir(d)) rank.set(d, rank.size);
  let best = -1;
  let bestRank = Infinity;
  for (let i = 0; i < rows.length; i++) {
    const { src, dst } = rows[i];
    const r = Math.min(
      src?.rowType === 'dir' ? rank.get(src.path) ?? Infinity : Infinity,
      dst?.rowType === 'dir' ? rank.get(dst.path) ?? Infinity : Infinity,
    );
    if (r === 0) return i;
    if (r < bestRank) { best = i; bestRank = r; }
  }
  return best;
}

export function mergeRows(srcRows: DisplayRow[], dstRows: DisplayRow[]): MergedRow[] {
  const merged: MergedRow[] = [];
  let si = 0, di = 0;
  while (si < srcRows.length || di < dstRows.length) {
    const s = si < srcRows.length ? srcRows[si] : null;
    const d = di < dstRows.length ? dstRows[di] : null;
    if (!s) {
      merged.push({ src: null, dst: d });
      di++;
    } else if (!d) {
      merged.push({ src: s, dst: null });
      si++;
    } else {
      const cmp = s.key < d.key ? -1 : s.key > d.key ? 1 : 0;
      if (cmp === 0) { merged.push({ src: s, dst: d }); si++; di++; }
      else if (cmp < 0) { merged.push({ src: s, dst: null }); si++; }
      else { merged.push({ src: null, dst: d }); di++; }
    }
  }
  return merged;
}
